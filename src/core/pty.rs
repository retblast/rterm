//! Linux PTY setup and polling. The master never blocks. The slave is
//! inherited as standard input, output and error by the child alone.
use super::Size;
use std::{
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command},
};

fn result(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

pub(super) struct Pty {
    pub master: File,
    child: Child,
    pidfd: OwnedFd,
}

impl Pty {
    pub fn spawn(mut command: Command, size: Size) -> io::Result<Self> {
        let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
        // Each successful call returns a fresh descriptor owned by this function.
        let master =
            unsafe { File::from_raw_fd(result(libc::posix_openpt(flags | libc::O_NONBLOCK))?) };
        let fd = master.as_raw_fd();
        let slave = unsafe {
            result(libc::grantpt(fd))?;
            result(libc::unlockpt(fd))?;
            File::from_raw_fd(result(libc::ioctl(fd, libc::TIOCGPTPEER, flags))?)
        };
        resize(fd, size)?;
        command
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            // A non-interactive launcher can disable colour for its own logs.
            // Let the interactive shell set its own policy for this PTY.
            .env_remove("NO_COLOR")
            .env_remove("COLUMNS")
            .env_remove("LINES")
            .env_remove("TERM_PROGRAM")
            .env_remove("TERM_PROGRAM_VERSION");
        // Only async-signal-safe calls between fork and exec. The child
        // becomes a session leader and acquires its own foreground group.
        unsafe {
            command.pre_exec(|| {
                result(libc::setsid())?;
                result(libc::ioctl(0, libc::TIOCSCTTY, 0))?;
                result(libc::tcsetpgrp(0, libc::getpid()))?;
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) as libc::c_int };
        if pidfd < 0 {
            let err = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        Ok(Self {
            master,
            child,
            pidfd: unsafe { OwnedFd::from_raw_fd(pidfd) },
        })
    }

    pub fn cwd(&self) -> Option<std::path::PathBuf> {
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if fg > 0
            && let Ok(cwd) = std::fs::read_link(format!("/proc/{fg}/cwd"))
        {
            return Some(cwd);
        }
        std::fs::read_link(format!("/proc/{}/cwd", self.child.id())).ok()
    }

    pub fn foreground(&self) -> Option<super::Process> {
        // The master descriptor stays open for the lifetime of this owner.
        let pid = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if pid <= 0 {
            return None;
        }
        let data = std::fs::read(format!("/proc/{pid}/status")).ok()?;
        let status = String::from_utf8_lossy(&data);
        let field = |key: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .map(str::trim)
        };
        let name = field("Name:")?
            .chars()
            .filter(|c| !c.is_control())
            .take(16)
            .collect();
        let rss_kib = field("VmRSS:").and_then(|s| s.split_whitespace().next()?.parse().ok());
        Some(super::Process { pid, name, rss_kib })
    }

    pub fn busy(&self) -> bool {
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        fg > 0 && fg != self.child.id() as i32
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        resize(self.master.as_raw_fd(), size)
    }

    pub fn poll(
        &self,
        wake: &io::PipeReader,
        read: bool,
        write: bool,
        timeout: i32,
    ) -> io::Result<Ready> {
        let mut events = 0;
        if read {
            events |= libc::POLLIN;
        }
        if write {
            events |= libc::POLLOUT;
        }
        let mut fds = [
            libc::pollfd {
                fd: self.master.as_raw_fd(),
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.pidfd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
            return Ok(Ready::default());
        }
        Ok(Ready {
            wake: fds[1].revents != 0,
            exited: fds[2].revents != 0,
            read: fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0,
            write: fds[0].revents & libc::POLLOUT != 0,
        })
    }
}

#[derive(Default)]
pub(super) struct Ready {
    pub wake: bool,
    pub exited: bool,
    pub read: bool,
    pub write: bool,
}

fn resize(fd: RawFd, size: Size) -> io::Result<()> {
    let ws = libc::winsize {
        ws_col: size.cols,
        ws_row: size.rows,
        ws_xpixel: size.cols.saturating_mul(size.width),
        ws_ypixel: size.rows.saturating_mul(size.height),
    };
    result(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) })?;
    Ok(())
}

impl Drop for Pty {
    fn drop(&mut self) {
        // The pidfd remains live and the child unreaped until this point.
        // Give the foreground job and shell time to react to hangup.
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        unsafe {
            libc::kill(self.child.id() as i32, libc::SIGHUP);
            let mut fd = libc::pollfd {
                fd: self.pidfd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            libc::poll(&mut fd, 1, 200);
        }
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) fn wake_pipe() -> io::Result<(io::PipeReader, io::PipeWriter)> {
    let (reader, writer) = io::pipe()?;
    result(unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
    Ok((reader, writer))
}

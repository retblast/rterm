use super::*;

fn terminal() -> Vt {
    Vt::new(Size::new(24, 4, 1, 1)).unwrap()
}

fn text(frame: &Snapshot) -> String {
    frame
        .lines
        .iter()
        .map(|line| line.iter().map(|c| c.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn fragmented_graphemes_attributes_and_replies() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    for b in "\x1b]2;test\x07\x1b[1;38;2;10;32;255m界e\u{301}\x1b[0m".as_bytes() {
        assert!(vt.write(&[*b]).unwrap().is_empty());
    }
    assert_eq!(vt.write(b"\x1b[6n").unwrap(), b"\x1b[1;4R");
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.title, "test");
    assert_eq!(frame.cursor, Some((3, 0)));
    let row = &frame.lines[0];
    assert_eq!(row[0].text, "界");
    assert_eq!(row[0].fg, 0x0a20ff);
    assert!(row[0].bold);
    assert_eq!(row[1].text, "");
    assert_eq!(row[2].text, "e\u{301}");
    assert_eq!(row[3].bg, 0x242424);
    assert_eq!(row[3].fg, 0xe4e4e0);
    let saved = frame.clone();
    vt.write(b"x").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(Arc::ptr_eq(&saved.lines[3], &frame.lines[3]));
    assert_eq!(saved.lines[0][3].text, " ");
    assert_eq!(frame.lines[0][3].text, "x");
}

#[test]
fn hyperlinks_and_text_links_are_read_from_the_row() {
    // The wide terminal keeps the test text on one row.
    let mut vt = Vt::new(Size::new(48, 6, 1, 1)).unwrap();
    let mut frame = Snapshot::default();
    // An OSC 8 link with an allowed destination.
    vt.write(b"\x1b]8;;https://example.com/a\x1b\\link\x1b]8;;\x1b\\ out")
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(
        frame.lines[0][0].link.as_deref(),
        Some("https://example.com/a")
    );
    assert_eq!(
        frame.lines[0][3].link.as_deref(),
        Some("https://example.com/a")
    );
    assert_eq!(frame.lines[0][4].link, None);
    // A destination with a refused scheme is not a link.
    vt.write(b"\r\n\x1b]8;;file:///etc/passwd\x1b\\bad\x1b]8;;\x1b\\")
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.lines[1][0].link, None);
    // A row that does not change keeps its link.
    assert_eq!(
        frame.lines[0][0].link.as_deref(),
        Some("https://example.com/a")
    );
    // A plain text link is detected in the row.
    vt.write(b"\r\nplain https://example.com/x text").unwrap();
    vt.update(&mut frame).unwrap();
    let row = &frame.lines[2];
    assert_eq!(row[6].link.as_deref(), Some("https://example.com/x"));
    assert_eq!(row[26].link.as_deref(), Some("https://example.com/x"));
    assert_eq!(row[27].link, None);
}

#[test]
fn modes_and_resize() {
    let mut vt = terminal();
    assert_eq!(vt.key("up", "", 0).unwrap(), b"\x1b[A");
    assert_eq!(vt.key("c", "", 2).unwrap(), b"\x03");
    assert_eq!(vt.key("c", "c", 2).unwrap(), b"\x03");
    assert_eq!(vt.key("enter", "", 0).unwrap(), b"\r");
    assert_eq!(vt.key("a", "A", 1).unwrap(), b"A");
    assert_eq!(vt.key("space", " ", 0).unwrap(), b" ");
    assert_eq!(vt.paste(b"a\nb".to_vec()).unwrap(), b"a\rb");
    vt.resize(Size::new(32, 5, 7, 13)).unwrap();
    assert_eq!(vt.write(b"\x1b[18t").unwrap(), b"\x1b[8;5;32t");
    vt.write(b"\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h")
        .unwrap();
    assert_eq!(vt.key("up", "", 0).unwrap(), b"\x1bOA");
    assert_eq!(
        vt.paste(b"a\nb".to_vec()).unwrap(),
        b"\x1b[200~a\nb\x1b[201~"
    );
    assert_eq!(vt.mouse(4, 2, 1, 0).unwrap(), b"\x1b[<0;5;3M");
    let mut frame = Snapshot::default();
    vt.update(&mut frame).unwrap();
    assert!(frame.mouse_tracking);
    assert_eq!(frame.lines.len(), 5);
    assert_eq!(frame.lines[0].len(), 32);
}

#[test]
fn in_band_resize_report_is_returned() {
    let mut vt = terminal();
    assert!(vt.resize(Size::new(30, 5, 7, 13)).unwrap().is_empty());
    assert!(vt.write(b"\x1b[?2048h").unwrap().is_empty());
    assert_eq!(
        vt.resize(Size::new(40, 8, 7, 13)).unwrap(),
        b"\x1b[48;8;40;104;280t"
    );
    // A write after the resize still works; overflow is not sticky.
    assert_eq!(vt.write(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
}

#[test]
fn scrollback_stays_anchored_and_alternate_screen_restores() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix")
        .unwrap();
    vt.scroll(-2);
    vt.update(&mut frame).unwrap();
    let before = text(&frame);
    assert!(before.starts_with("one"));
    vt.write(b"\r\nseven").unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(before, text(&frame));
    vt.scroll(0);
    vt.write(b"\x1b[?1049h\x1b[Halt").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.alternate);
    assert!(text(&frame).starts_with("alt"));
    vt.write(b"\x1b[?1049l").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(!frame.alternate);
    assert!(text(&frame).contains("seven"));
}

/// A Kitty graphics sequence that transmits one image and places it.
///
/// The image uses the direct medium, so the terminal never reads a file
/// of the host. The cursor does not move after the placement.
fn kitty_transmit(id: u32, format: u32, width: u32, height: u32, payload: &str) -> String {
    format!("\x1b_Ga=T,t=d,f={format},s={width},v={height},i={id},c=2,r=1,C=1;{payload}\x1b\\")
}

#[test]
fn a_direct_image_is_stored_and_placed() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    let image = &frame.graphics.images[0];
    assert_eq!(image.id, 1);
    assert_eq!(image.width, 1);
    assert_eq!(image.height, 1);
    // The stored pixels are red, green, blue and alpha.
    assert_eq!(&image.pixels[..], &[0x10, 0x20, 0x30, 0xff][..]);
    assert_eq!(frame.graphics.placements.len(), 1);
    let placement = &frame.graphics.placements[0];
    assert_eq!(placement.image_id, 1);
    assert_eq!(placement.cols, 2);
    assert_eq!(placement.rows, 1);
    assert_eq!(placement.col, 0);
    assert_eq!(placement.row, 0);
    assert!(placement.visible);
}

#[test]
fn a_png_image_is_decoded() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    // A two by two PNG with a red and a green pixel per row.
    let payload = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEElEQVR4nGP4z8DwHwohFABFzAf5Zsv/OQAAAABJRU5ErkJggg==";
    vt.write(kitty_transmit(1, 100, 2, 2, payload).as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    let image = &frame.graphics.images[0];
    assert_eq!((image.width, image.height), (2, 2));
    assert_eq!(
        &image.pixels[..],
        &[
            0xff, 0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0xff, 0x00, 0x00, 0xff, 0x00, 0xff,
            0x00, 0xff,
        ][..]
    );
}

#[test]
fn a_malformed_image_is_refused() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    // The payload is not base64.
    vt.write(kitty_transmit(1, 24, 1, 1, "!!!!").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.images.is_empty());
    // The payload has the wrong length for the size of the image.
    vt.write(kitty_transmit(2, 24, 1, 1, "ECAwQFBg").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.images.is_empty());
    assert!(frame.graphics.placements.is_empty());
}

#[test]
fn a_file_transfer_is_refused() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    // The file medium reads the host file system, so the terminal
    // refuses it.
    vt.write(b"\x1b_Ga=T,t=f,f=24,s=1,v=1,i=1,c=2,r=1;ECAw\x1b\\")
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.images.is_empty());
    assert!(frame.graphics.placements.is_empty());
}

#[test]
fn an_oversized_transfer_is_dropped() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    let payload = "A".repeat(graphics::CHUNK_LIMIT + 1);
    let sequence = format!("\x1b_Ga=T,t=d,f=24,s=1,v=1,i=1,c=2,r=1;{payload}\x1b\\");
    vt.write(sequence.as_bytes()).unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.images.is_empty());
    assert!(frame.graphics.placements.is_empty());
}

#[test]
fn a_deleted_image_is_released() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    vt.write(b"\x1b_Ga=d,d=I,i=1\x1b\\").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.images.is_empty());
    assert!(frame.graphics.placements.is_empty());
}

#[test]
fn a_replaced_image_changes_the_pixels() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    let first = frame.graphics.images[0].generation;
    vt.write(kitty_transmit(1, 24, 1, 1, "QFBg").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    let image = &frame.graphics.images[0];
    // The generation changes, so a cached texture becomes stale.
    assert_ne!(image.generation, first);
    assert_eq!(&image.pixels[..], &[0x40, 0x50, 0x60, 0xff][..]);
}

#[test]
fn a_scrolled_image_leaves_the_viewport() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.placements.iter().any(|p| p.visible));
    // The screen scrolls the image out of the viewport.
    vt.write("\r\n".repeat(20).as_bytes()).unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.graphics.placements.iter().all(|p| !p.visible));
}

#[test]
fn a_resized_terminal_keeps_the_image() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    vt.resize(Size::new(40, 8, 7, 13)).unwrap();
    vt.update(&mut frame).unwrap();
    // The image stays in the storage after a resize.
    assert_eq!(frame.graphics.images.len(), 1);
    // Every placement still refers to an image of the snapshot.
    for placement in frame.graphics.placements.iter() {
        assert!(frame.graphics.has_image(placement.image_id));
    }
}

#[test]
fn the_alternate_screen_has_its_own_images() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(kitty_transmit(1, 24, 1, 1, "ECAw").as_bytes())
        .unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.graphics.images.len(), 1);
    // The alternate screen has its own storage.
    vt.write(b"\x1b[?1049h").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(frame.alternate);
    assert!(frame.graphics.images.is_empty());
    // The image returns with the primary screen.
    vt.write(b"\x1b[?1049l").unwrap();
    vt.update(&mut frame).unwrap();
    assert!(!frame.alternate);
    assert_eq!(frame.graphics.images.len(), 1);
}

fn shell(script: &str) -> Session {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-c", script])
        .env_remove("BASH_ENV");
    Session::start(command, 80, 8).unwrap()
}

fn wait(session: &Session, predicate: impl Fn(&Snapshot) -> bool) -> Arc<Snapshot> {
    let start = Instant::now();
    loop {
        let frame = session.snapshot();
        assert!(frame.error.is_none(), "{:?}", frame.error);
        if predicate(&frame) {
            return frame;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "terminal did not reach expected state: {:?}",
            text(&frame).trim()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn session_palette_sets_the_default_and_ansi_colours() {
    let palette = Palette {
        foreground: 0x112233,
        background: 0x445566,
        cursor: 0x778899,
        ansi: [0xaabbcc; 16],
    };
    let options = SessionOptions {
        palette,
        scrollback_lines: 100,
        scrollback_bytes: 4096,
    };
    let table = palette.to_256();
    assert_eq!(table[16], [0, 0, 0]);
    assert_eq!(table[231], [255, 255, 255]);
    assert_eq!(table[232], [8, 8, 8]);
    assert_eq!(table[255], [238, 238, 238]);
    let mut vt = Vt::with_options(Size::new(24, 4, 1, 1), &options).unwrap();
    let mut frame = Snapshot::default();
    vt.write(b"\x1b[31mred\x1b[0m plain").unwrap();
    vt.update(&mut frame).unwrap();
    assert_eq!(frame.theme_foreground, 0x112233);
    assert_eq!(frame.theme_background, 0x445566);
    assert_eq!(frame.theme_cursor, 0x778899);
    let row = &frame.lines[0];
    // The ANSI red entry comes from the session palette.
    assert_eq!(row[0].fg, 0xaabbcc);
    // Plain text uses the default foreground and background.
    assert_eq!(row[4].fg, 0x112233);
    assert_eq!(row[4].bg, 0x445566);
}

#[test]
fn scrollback_limits_follow_the_session_options() {
    let small = SessionOptions {
        scrollback_lines: 300,
        scrollback_bytes: 32 * 1024 * 1024,
        ..Default::default()
    };
    let large = SessionOptions {
        scrollback_lines: 10_000,
        scrollback_bytes: 32 * 1024 * 1024,
        ..Default::default()
    };
    let mut limited = Vt::with_options(Size::new(24, 4, 1, 1), &small).unwrap();
    let mut roomy = Vt::with_options(Size::new(24, 4, 1, 1), &large).unwrap();
    for index in 0..2000 {
        let line = format!("line{index}\r\n");
        limited.write(line.as_bytes()).unwrap();
        roomy.write(line.as_bytes()).unwrap();
    }
    let (limited_total, _) = limited.position().unwrap();
    let (roomy_total, _) = roomy.position().unwrap();
    assert!(
        limited_total < roomy_total,
        "{limited_total} vs {roomy_total}"
    );
    // The limit keeps a bounded history. Ghostty keeps whole pages, so
    // the exact count stays below the limit plus one page.
    assert!(limited_total < 1000, "{limited_total}");
    assert!(roomy_total > 2000, "{roomy_total}");
}

#[test]
fn scrollback_byte_limits_prune_the_history() {
    let small = SessionOptions {
        scrollback_lines: 10_000,
        scrollback_bytes: 64 * 1024,
        ..Default::default()
    };
    let large = SessionOptions {
        scrollback_lines: 10_000,
        scrollback_bytes: 32 * 1024 * 1024,
        ..Default::default()
    };
    let mut limited = Vt::with_options(Size::new(24, 4, 1, 1), &small).unwrap();
    let mut roomy = Vt::with_options(Size::new(24, 4, 1, 1), &large).unwrap();
    for index in 0..2000 {
        let line = format!("line{index}{}\r\n", "x".repeat(200));
        limited.write(line.as_bytes()).unwrap();
        roomy.write(line.as_bytes()).unwrap();
    }
    let (limited_total, _) = limited.position().unwrap();
    let (roomy_total, _) = roomy.position().unwrap();
    assert!(
        limited_total < roomy_total,
        "{limited_total} vs {roomy_total}"
    );
}

#[test]
fn launcher_colour_policy_does_not_disable_the_interactive_terminal() {
    let mut command = Command::new("bash");
    command
        .env_remove("BASH_ENV")
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .args([
            "--noprofile",
            "--norc",
            "-c",
            r#"printf '%s/%s/%s' "$TERM" "$COLORTERM" "${NO_COLOR-unset}""#,
        ]);
    let session = Session::start(command, 80, 8).unwrap();
    let frame = wait(&session, |s| s.exited);
    assert_eq!(text(&frame).trim(), "xterm-256color/truecolor/unset");
}

#[test]
fn curses_colours_survive_alternate_screen_and_pair_resets() {
    let mut vt = terminal();
    let mut frame = Snapshot::default();
    vt.write(b"\x1b[?1049h\x1b[H\x1b[30m\x1b[46mA\x1b[7mB\x1b[0m")
        .unwrap();
    vt.write(b"\x1b[90mC\x1b[38;5;196;48;5;21mD\x1b[39;49mE")
        .unwrap();
    vt.update(&mut frame).unwrap();
    let cells = &frame.lines[0];
    assert_ne!(cells[0].fg, cells[0].bg);
    assert_eq!(cells[0].fg, cells[1].bg);
    assert_eq!(cells[0].bg, cells[1].fg);
    assert_ne!(cells[2].fg, cells[0].fg);
    assert_eq!((cells[3].fg, cells[3].bg), (0xff0000, 0x0000ff));
    assert_eq!((cells[4].fg, cells[4].bg), (0xe4e4e0, 0x242424));
}

#[test]
fn shell_resize_and_independent_sessions() {
    let a = shell(
        "test -t 0 && test -t 1 && test -t 2 && echo ready; read -r name; echo got-$name; stty size",
    );
    let b = shell("echo independent; read -r name");
    wait(&a, |s| text(s).contains("ready"));
    wait(&b, |s| text(s).contains("independent"));
    a.resize_pixels(68, 12, 8, 16);
    a.send(b"input\r".to_vec());
    let frame = wait(&a, |s| s.exited);
    assert!(text(&frame).contains("got-input"));
    assert!(text(&frame).contains("12 68"));
    assert_eq!(frame.lines.len(), 12);
    assert_eq!(b.snapshot().lines.len(), 8);
    assert!(!b.snapshot().exited);
    assert!(!text(&b.snapshot()).contains("input"));
}

#[test]
fn unread_frames_coalesce_without_losing_pty_bytes() {
    let session = shell("for ((i=0; i<12000; ++i)); do echo line-$i; done; printf 'finished'");
    let frame = wait(&session, |s| s.exited);
    assert_eq!(session.changed.len(), 1);
    assert!(text(&frame).contains("line-11999"));
    assert!(text(&frame).contains("finished"));
}

#[test]
fn cancellation_and_shutdown_reap_the_child() {
    let session = shell("trap 'echo cancelled' INT; echo $$; read -r x; read -r y");
    let frame = wait(&session, |s| {
        text(s).starts_with(|c: char| c.is_ascii_digit())
    });
    let pid = text(&frame)
        .lines()
        .next()
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    session.key("c", None, true, false, false);
    wait(&session, |s| text(s).contains("cancelled"));
    let monitor = session.changed.clone();
    drop(session);
    let start = Instant::now();
    while !monitor.is_closed() {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn reports_pass_through_the_pty() {
    let session = shell(
        r#"stty raw -echo; printf '\033[2;7H\033[6n'; IFS= read -rn 6 result; [[ "$result" == $'\033[2;7R' ]] && echo confirmed"#,
    );
    let frame = wait(&session, |s| s.exited);
    assert!(text(&frame).contains("confirmed"));
}

#[test]
fn in_band_resize_report_reaches_the_pty() {
    let session = shell(
        r#"stty raw -echo
expected=$'\033[48;12;68;192;544'
printf '\033[?2048hready'
IFS= read -rd t result
[[ "$result" == "$expected" ]] && echo confirmed"#,
    );
    wait(&session, |s| text(s).contains("ready"));
    session.resize_pixels(68, 12, 8, 16);
    let frame = wait(&session, |s| s.exited);
    assert!(text(&frame).contains("confirmed"));
}

#[test]
fn partial_writes_preserve_large_input() {
    let session = shell(
        "stty raw -echo; echo ready; dd bs=4096 count=64 iflag=fullblock 2>/dev/null | wc -c",
    );
    wait(&session, |s| text(s).contains("ready"));
    session.send(vec![b'x'; 262_144]);
    let frame = wait(&session, |s| s.exited);
    assert!(text(&frame).contains("262144"));
}

#[test]
fn interactive_job_control_and_interrupt() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "ready> ");
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |s| text(s).contains("ready>"));
    session.send(b"sleep 60\r".to_vec());
    let frame = wait(&session, |s| {
        s.busy
            && s.foreground
                .as_ref()
                .is_some_and(|p| p.name == "sleep" && p.rss_kib.is_some_and(|rss| rss > 0))
    });
    let pid = frame.foreground.as_ref().unwrap().pid;
    session.key("c", None, true, false, false);
    wait(&session, |s| {
        !s.busy
            && s.foreground
                .as_ref()
                .is_some_and(|p| p.pid != pid && p.name == "bash")
            && text(s).matches("ready>").count() == 2
    });
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn directory_changes_without_terminal_input() {
    let mut command = Command::new("bash");
    command
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "echo ready; sleep 0.2; cd /; read -r line",
        ])
        .env_remove("BASH_ENV")
        .current_dir(std::env::temp_dir());
    let session = Session::start(command, 80, 8).unwrap();
    let initial = wait(&session, |s| text(s).contains("ready"));
    if initial.cwd.is_some() {
        wait(&session, |s| {
            s.cwd.as_deref() == Some(std::path::Path::new("/"))
        });
    }
}

#[test]
fn directory_changes_follow_the_shell() {
    let mut command = Command::new("bash");
    command
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "echo ready; read -r arg; cd /; read -r arg",
        ])
        .env_remove("BASH_ENV")
        .current_dir(std::env::temp_dir());
    let session = Session::start(command, 80, 8).unwrap();
    let frame = wait(&session, |s| text(s).contains("ready"));
    if frame.cwd.is_none() {
        // A restricted procfs may hide the child working directory.
        return;
    }
    session.send(b"go\r".to_vec());
    wait(&session, |s| {
        s.cwd.as_deref() == Some(std::path::Path::new("/"))
    });
}

#[test]
fn directory_changes_follow_a_foreground_subshell() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env("PS1", "outer> ")
        .current_dir(std::env::temp_dir());
    let session = Session::start(command, 80, 8).unwrap();
    let frame = wait(&session, |s| text(s).contains("outer>"));
    if frame.cwd.is_none() {
        // A restricted procfs may hide the child working directory.
        return;
    }
    session.send(b"bash --noprofile --norc -c 'cd /; echo subshell-ready; sleep 2'\r".to_vec());
    wait(&session, |s| text(s).contains("subshell-ready"));
    wait(&session, |s| {
        s.cwd.as_deref() == Some(std::path::Path::new("/"))
    });
}

#[test]
fn history_rows_keep_soft_wrap_flags() {
    let mut vt = Vt::new(Size::new(80, 8, 1, 1)).unwrap();
    vt.write(
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaNEEDLE\n",
    )
    .unwrap();
    let mut frame = Snapshot::default();
    vt.update(&mut frame).unwrap();
    let mut buf = Vec::new();
    let rows = vt.history_rows(0, 2, &mut buf).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].wrapped);
    assert!(!rows[1].wrapped);
    assert_eq!(rows[0].text, format!("{}NE", "a".repeat(78)));
    assert_eq!(rows[1].text, "EDLE");
    assert_eq!(rows[2].text, "");
}

#[test]
fn search_reveals_older_rows_and_wraps() {
    let session = shell(
        "echo '界MATCH match'; for ((i=0;i<1400;++i)); do echo $i; done; echo 'last match'; read -r x",
    );
    wait(&session, |s| text(s).contains("last match"));
    let options = SearchOptions::default();
    session.search("Match".into(), options, SearchDirection::Previous);
    wait(&session, |s| {
        s.hit.is_some_and(|(_, start, end)| (start, end) == (5, 9))
    });
    session.search("Match".into(), options, SearchDirection::Previous);
    wait(&session, |s| s.hit == Some((0, 8, 12)));
    session.search("Match".into(), options, SearchDirection::Previous);
    wait(&session, |s| s.hit == Some((0, 2, 6)));
    session.search("Match".into(), options, SearchDirection::Previous);
    wait(&session, |s| {
        s.hit.is_some_and(|(_, start, end)| (start, end) == (5, 9))
    });
    session.search(String::new(), options, SearchDirection::Previous);
    wait(&session, |s| s.hit.is_none() && s.hits.is_empty());
}

/// Concatenates the highlighted cells. A logical match that crosses a
/// soft wrap spans one hit per physical row.
fn hit_text(frame: &Snapshot) -> String {
    frame
        .hits
        .iter()
        .map(|&(row, start, end)| {
            frame
                .lines
                .get(row)
                .and_then(|line| line.get(start..=end))
                .map(|cells| {
                    cells
                        .iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<String>()
                })
                .unwrap_or_default()
        })
        .collect()
}

#[test]
fn search_maps_wrapped_unicode_matches_to_physical_rows() {
    // 78 characters put the marker across the wrap at 80 columns.
    let session = shell("printf 'a%.0s' {1..78}; printf 'NEEDLE\\n'; read -r x");
    // The grid holds the marker across two rows, so the joined text is
    // the only place where the whole word appears.
    wait(&session, |s| text(s).replace('\n', "").contains("NEEDLE"));
    let options = SearchOptions::default();
    session.search("NEEDLE".into(), options, SearchDirection::Previous);
    let frame = wait(&session, |s| !s.searching && !s.hits.is_empty());
    assert_eq!(hit_text(&frame), "NEEDLE");
    assert_eq!(frame.hits.len(), 2, "{:?}", frame.hits);

    // Reflow with a narrower grid must keep the same logical match.
    session.resize(40, 8);
    wait(&session, |s| {
        s.lines.first().is_some_and(|row| row.len() == 40)
    });
    let frame = wait(&session, |s| !s.searching && !s.hits.is_empty());
    assert_eq!(hit_text(&frame), "NEEDLE");
    assert!(frame.hits.len() >= 2, "{:?}", frame.hits);
}

#[test]
fn search_reports_invalid_expressions_without_moving_the_viewport() {
    let session = shell("echo 'literal ( text'; read -r x");
    wait(&session, |s| text(s).contains("literal"));
    let regex = SearchOptions {
        case_sensitive: false,
        regex: true,
    };
    session.search("(unclosed".into(), regex, SearchDirection::Previous);
    let failed = wait(&session, |s| s.search_error.is_some());
    assert!(failed.hit.is_none() && failed.hits.is_empty());

    // The same text stays searchable as a literal pattern.
    let literal = SearchOptions::default();
    session.search("literal ( text".into(), literal, SearchDirection::Previous);
    let found = wait(&session, |s| s.search_error.is_none() && s.hit.is_some());
    assert_eq!(hit_text(&found), "literal ( text");
}

#[test]
fn search_drops_matches_that_pruning_removed() {
    let mut command = Command::new("bash");
    command
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "echo old-marker; for ((i=0;i<400;++i)); do echo line-$i; done; \
             echo new-marker; read -r x",
        ])
        .env_remove("BASH_ENV");
    let options = SessionOptions {
        scrollback_lines: 64,
        scrollback_bytes: 1024 * 1024,
        ..Default::default()
    };
    let session = Session::spawn_command_with(command, 80, 8, &options).unwrap();
    wait(&session, |s| text(s).contains("new-marker"));

    let search = SearchOptions::default();
    session.search("old-marker".into(), search, SearchDirection::Previous);
    let frame = wait(&session, |s| !s.searching);
    assert!(frame.hits.is_empty(), "{:?}", frame.hits);

    session.search("new-marker".into(), search, SearchDirection::Previous);
    let frame = wait(&session, |s| !s.searching && !s.hits.is_empty());
    assert_eq!(hit_text(&frame), "new-marker");
}

#[test]
fn search_reaches_an_old_marker_in_a_large_history() {
    let session = shell(
        "echo top-needle; for ((i=0;i<9000;++i)); do echo line-$i; done; \
         echo bottom-needle; read -r x",
    );
    wait(&session, |s| text(s).contains("bottom-needle"));
    let options = SearchOptions::default();
    session.search("top-needle".into(), options, SearchDirection::Previous);
    let frame = wait(&session, |s| !s.searching && !s.hits.is_empty());
    assert_eq!(hit_text(&frame), "top-needle");
}

#[test]
fn export_returns_logical_lines_without_trailing_blank_rows() {
    let session = shell("printf 'first-line\\nsecond'; read -r x");
    wait(&session, |s| text(s).contains("second"));
    let text = session.export_scrollback().recv_blocking().unwrap();
    let text = text.expect("scrollback");
    assert!(text.contains("first-line\nsecond"), "{text:?}");
    assert!(text.ends_with('\n'));
    assert!(!text.ends_with("\n\n"), "{text:?}");
}

#[test]
fn exited_session_keeps_searchable_output_until_close() {
    let session = shell("echo start; seq 1 100; echo end");
    let last = wait(&session, |s| s.exited);
    assert!(last.cursor.is_none());
    assert!(text(&last).contains("end"));
    let options = SearchOptions::default();
    session.search("start".into(), options, SearchDirection::Previous);
    let first = wait(&session, |s| s.hit.is_some());
    assert!(text(&first).contains("start"));
    session.scroll(0);
    session.resize(40, 10);
    let resized = wait(&session, |s| s.lines.len() == 10);
    assert!(resized.exited && resized.cursor.is_none());
    assert!(text(&resized).contains("end"));
    let monitor = session.changed.clone();
    drop(session);
    while monitor.recv_blocking().is_ok() {}
}

#[test]
fn moving_a_live_session_keeps_its_pid_scrollback_and_command_result() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "ready> ");
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |snapshot| text(snapshot).contains("ready>"));
    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |snapshot| {
        text(snapshot).matches("ready>").count() >= 2
    });

    session.send(b"seq 1 300; sleep 60 &\r".to_vec());
    wait(&session, |snapshot| {
        snapshot.command.status == CommandStatus::Success
            && snapshot
                .foreground
                .as_ref()
                .is_some_and(|process| process.pid > 0)
    });
    session.scroll(-100);
    let scrolled = wait(&session, |snapshot| text(snapshot).contains("1"));
    let pid = scrolled.foreground.as_ref().unwrap().pid;
    let command = scrolled.command;
    let history = text(&scrolled);

    // A workspace transfer moves the session owner. It does not start a
    // replacement process or replace the terminal state.
    let moved = Some(session);
    let session = moved.as_ref().unwrap();
    let after = session.snapshot();
    assert_eq!(after.command, command);
    assert_eq!(
        after.foreground.as_ref().map(|process| process.pid),
        Some(pid)
    );
    assert_eq!(text(&after), history);
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    session.key("c", None, true, false, false);
}

#[test]
fn focus_reports_require_mode_1004() {
    let mut vt = terminal();
    assert!(vt.focus(false).unwrap().is_empty());
    vt.write(b"\x1b[?1004h").unwrap();
    assert_eq!(vt.focus(false).unwrap(), b"\x1b[O");
    assert_eq!(vt.focus(true).unwrap(), b"\x1b[I");
    vt.write(b"\x1b[?1004l").unwrap();
    assert!(vt.focus(true).unwrap().is_empty());
}

#[test]
fn terminal_control_keys() {
    let mut vt = terminal();
    for (key, mods, expected) in [
        ("tab", 0, &b"\t"[..]),
        ("tab", 1, b"\x1b[Z"),
        ("i", 2, b"\t"),
        ("[", 2, b"\x1b"),
        ("m", 2, b"\r"),
        ("@", 2, b"\x00"),
        ("^", 2, b"\x1e"),
        ("_", 2, b"\x1f"),
        ("?", 2, b"\x7f"),
        ("space", 2, b"\x00"),
        ("f6", 0, b"\x1b[17~"),
        ("f10", 0, b"\x1b[21~"),
    ] {
        assert_eq!(
            vt.key(key, "", mods).unwrap(),
            expected,
            "{key} modifiers {mods}"
        );
    }
}

#[test]
fn kitty_keyboard_disambiguates_control_aliases() {
    let mut vt = terminal();
    vt.write(b"\x1b[>1u").unwrap();
    assert_eq!(vt.key("i", "", 2).unwrap(), b"\x1b[105;5u");
    assert_eq!(vt.key("m", "", 2).unwrap(), b"\x1b[109;5u");
    assert_eq!(vt.key("[", "", 2).unwrap(), b"\x1b[91;5u");
    vt.write(b"\x1b[<u").unwrap();
    assert_eq!(vt.key("i", "", 2).unwrap(), b"\t");
}

fn integration_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts/shell-integration")
        .join(name)
}

#[test]
fn command_markers_publish_independent_per_session_state() {
    // Split writes force the observer across reads. The silent exit 101
    // is a failure even though nothing was printed about it.
    let failed = shell(
        r"printf '\033]13'; sleep 0.05; printf '3;C\a'; printf '\033]133;D;10'; sleep 0.05; printf '1\a'; sleep 2",
    );
    // An error message on stderr means nothing: the reported code is 0.
    let ok = shell(
        r"printf '\033]133;C\a'; echo a-problem-on-stderr >&2; printf '\033]133;D;0\a'; sleep 2",
    );
    let failed = wait(&failed, |s| s.command.status == CommandStatus::Failure);
    let ok = wait(&ok, |s| s.command.status == CommandStatus::Success);
    assert_ne!(failed.command.session, ok.command.session);
    assert!(failed.command.session > 0 && ok.command.session > 0);
    assert_eq!(failed.command.exit_code, Some(101));
    assert_eq!(ok.command.exit_code, Some(0));
    assert_eq!(failed.command.seq, 1);
    assert_eq!(ok.command.seq, 1);
}

#[test]
fn sourced_bash_hook_publishes_command_results() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "ready> ");
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |s| text(s).contains("ready>"));

    // Without integration a failing command stays Unknown.
    session.send(b"false\r".to_vec());
    wait(&session, |s| text(s).matches("ready>").count() == 2);
    assert_eq!(session.snapshot().command.status, CommandStatus::Unknown);

    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("ready>").count() == 3);

    session.send(b"false\r".to_vec());
    let failed = wait(&session, |s| s.command.status == CommandStatus::Failure);
    assert_eq!(failed.command.exit_code, Some(1));

    // A pipeline reports the last command's status.
    let seq = failed.command.seq;
    session.send(b"true | false\r".to_vec());
    let piped = wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Failure
    });
    assert_eq!(piped.command.exit_code, Some(1));

    // Stderr text alone never reads as failure.
    let seq = piped.command.seq;
    session.send(b"echo a-problem-on-stderr >&2; true\r".to_vec());
    let ok = wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    assert_eq!(ok.command.exit_code, Some(0));

    // A confirmed Ctrl+C interrupt differs from a plain exit 130.
    let seq = ok.command.seq;
    session.send(b"sleep 30\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Running
    });
    session.key("c", None, true, false, false);
    let interrupted = wait(&session, |s| s.command.status == CommandStatus::Interrupted);
    assert_eq!(interrupted.command.exit_code, Some(130));

    session.send(b"exit\r".to_vec());
    let exited = wait(&session, |s| {
        s.exited && s.command.status == CommandStatus::Exited
    });
    assert_eq!(exited.command.status, CommandStatus::Exited);
}

#[test]
fn sourced_fish_hook_publishes_command_results() {
    let mut command = Command::new("fish");
    command.args(["--interactive", "--no-config"]);
    let Ok(session) = Session::start(command, 80, 8) else {
        return;
    };
    session.send(format!("source {}\r", integration_path("rterm.fish").display()).into_bytes());
    session.send(b"false\r".to_vec());
    let failed = wait(&session, |s| s.command.status == CommandStatus::Failure);
    assert_eq!(failed.command.exit_code, Some(1));
    let seq = failed.command.seq;
    session.send(b"true\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn last_output_copies_text_without_prompt_or_echo() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "prompt> ");
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |s| text(s).contains("prompt>"));

    // Without shell integration there is no command range at all.
    assert_eq!(session.copy_output().recv_blocking().unwrap(), None);

    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("prompt>").count() >= 2);

    let seq = session.snapshot().command.seq;
    session.send(b"echo first-line\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    let output = session.copy_output().recv_blocking().unwrap();
    let output = output.expect("output range");
    assert!(output.text.contains("first-line"), "{output:?}");
    assert!(!output.text.contains("echo first-line"), "{output:?}");
    assert!(!output.text.contains("prompt>"), "{output:?}");

    // An empty command keeps an empty range, not a missing one.
    let seq = session.snapshot().command.seq;
    session.send(b"true\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    let output = session.copy_output().recv_blocking().unwrap();
    assert_eq!(output.map(|text| text.text).as_deref(), Some(""));

    // Repeated commands replace the range instead of appending to it.
    let seq = session.snapshot().command.seq;
    session.send(b"echo second-line\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    let output = session.copy_output().recv_blocking().unwrap().unwrap();
    assert!(output.text.contains("second-line"), "{output:?}");
    assert!(!output.text.contains("first-line"), "{output:?}");

    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn prompt_navigation_moves_between_prompts() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "prompt> ");
    // A short viewport keeps scrollback, so the jump has room to move.
    let session = Session::start(command, 80, 4).unwrap();
    wait(&session, |s| text(s).contains("prompt>"));
    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("prompt>").count() >= 2);

    for index in 0..4 {
        let seq = session.snapshot().command.seq;
        session.send(format!("echo row-{index}\r").into_bytes());
        wait(&session, |s| {
            s.command.seq > seq && text(s).contains(&format!("row-{index}"))
        });
    }
    // Wait until the viewport rests at the bottom prompt.
    wait(&session, |s| {
        s.lines.last().is_some_and(|line| {
            line.iter()
                .map(|c| c.text.as_str())
                .collect::<String>()
                .contains("prompt>")
        })
    });
    let before = session.snapshot();
    let top = before.lines[0]
        .iter()
        .map(|c| c.text.as_str())
        .collect::<String>();
    // The viewport is at the bottom, so the previous prompt is above it.
    session.jump_prompt(Direction::Previous);
    let jumped = wait(&session, |s| {
        s.lines
            .first()
            .is_some_and(|line| line.iter().map(|c| c.text.as_str()).collect::<String>() != top)
    });
    let moved = jumped.lines[0]
        .iter()
        .map(|c| c.text.as_str())
        .collect::<String>();
    assert!(moved.contains("prompt>"), "{moved:?}");
    // Moving forward reaches the next prompt below.
    session.jump_prompt(Direction::Next);
    let forward = wait(&session, |s| {
        s.lines
            .first()
            .is_some_and(|line| line.iter().map(|c| c.text.as_str()).collect::<String>() != moved)
    });
    assert!(
        text(&forward).contains("prompt> echo row-3"),
        "{}",
        text(&forward)
    );

    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn tracked_ranges_follow_the_cursor_and_read_text() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    // The prompt and the echoed input sit on their own row. The command
    // starts on the next row, which is where the output lands.
    vt.write(b"prompt> echo first-line\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"first-line\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "first-line");
}

#[test]
fn output_without_a_trailing_newline_keeps_its_last_row() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    vt.write(b"prompt> printf x\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"x").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "x");
}

#[test]
fn output_starts_after_input_echo_on_a_shared_row() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    // The command-start marker lands after the echoed text on the same
    // row. The first output row is the next one.
    vt.write(b"prompt> echo first").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"\r\nfirst\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "first");
}

#[test]
fn output_on_the_command_row_keeps_its_first_column() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    // A marker can share a row with the echoed command. The output must
    // start at the marker column, not at the row start.
    vt.write(b"prompt> printf x").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"x").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "x");
}

#[test]
fn ranges_survive_reflow() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    vt.write(b"prompt> echo text\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    let text = "alpha beta gamma delta";
    vt.write(format!("{text}\r\n").as_bytes()).unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    assert_eq!(
        history
            .last_output(&mut vt)
            .unwrap()
            .map(|o| o.text)
            .as_deref(),
        Some(text)
    );
    // Narrower columns reflow the row. The tracked range still covers it.
    vt.resize(Size::new(10, 4, 1, 1)).unwrap();
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert!(output.text.contains("alpha"), "{output:?}");
    assert!(output.text.contains("gamma"), "{output:?}");
    assert!(!output.text.contains("echo text"), "{output:?}");
}

#[test]
fn a_pruned_start_falls_back_to_the_retained_tail() {
    let options = SessionOptions {
        scrollback_lines: 200,
        scrollback_bytes: 1 << 20,
        ..Default::default()
    };
    let mut vt = Vt::with_options(Size::new(24, 4, 1, 1), &options).unwrap();
    let mut history = super::history::History::default();
    vt.write(b"prompt> seq 1 2000\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    for line in 0..2000 {
        vt.write(format!("line{line}\r\n").as_bytes()).unwrap();
    }
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    // The start anchor is 2000 rows younger than the output start but
    // the buffer holds only the tail, so the start is gone while the
    // end is retained. The fallback reports that tail as partial.
    let pruned = history
        .last_output(&mut vt)
        .unwrap()
        .expect("the retained tail stays copyable");
    assert!(pruned.partial);
    assert!(pruned.text.lines().any(|line| line == "line1999"));
    assert!(!pruned.text.lines().any(|line| line == "line0"));
    let selected = history
        .select_output(&mut vt)
        .unwrap()
        .expect("the retained tail stays selectable");
    assert!(selected.partial);
    assert_eq!(selected.first, 0);
    // Write far past the end anchor as well. Both anchors are gone, so
    // there is nothing left to report.
    for line in 0..2000 {
        vt.write(format!("more{line}\r\n").as_bytes()).unwrap();
    }
    assert_eq!(history.last_output(&mut vt).unwrap(), None);
}

#[test]
fn multiline_prompts_keep_the_output_range_clean() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "first-line\nsecond-line> ");
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |s| text(s).contains("second-line>"));
    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("second-line>").count() >= 2);

    let seq = session.snapshot().command.seq;
    session.send(b"echo payload\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    let output = session.copy_output().recv_blocking().unwrap().unwrap();
    assert!(output.text.contains("payload"), "{output:?}");
    assert!(!output.text.contains("first-line"), "{output:?}");
    assert!(!output.text.contains("second-line"), "{output:?}");
    assert!(!output.text.contains("echo payload"), "{output:?}");

    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn an_adjacent_prompt_does_not_enter_the_output() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    vt.write(b"prompt> printf x\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"x").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    // The shell prints the next prompt and the user types on the same row
    // after the finish marker. Neither may join the copied output.
    vt.write(b"prompt> typed").unwrap();
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "x");
}

#[test]
fn an_adjacent_prompt_stays_out_after_reflow() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    vt.write(b"prompt> printf x\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"x").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"prompt> ").unwrap();
    assert_eq!(
        history
            .last_output(&mut vt)
            .unwrap()
            .map(|o| o.text)
            .as_deref(),
        Some("x")
    );
    // The finish cell follows the text through reflow even when the next
    // prompt wraps onto the same logical line.
    vt.resize(Size::new(4, 4, 1, 1)).unwrap();
    assert_eq!(
        history
            .last_output(&mut vt)
            .unwrap()
            .map(|o| o.text)
            .as_deref(),
        Some("x")
    );
}

#[test]
fn a_multiline_output_stops_before_the_adjacent_prompt() {
    let mut vt = terminal();
    let mut history = super::history::History::default();
    vt.write(b"prompt> printf 'a\\nb'\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"a\r\nb").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"prompt> ").unwrap();
    let output = history.last_output(&mut vt).unwrap().unwrap();
    assert_eq!(output.text, "a\nb");
}

#[test]
fn copy_output_stops_before_the_next_prompt() {
    // A marker stream with no newline after the output leaves the next
    // prompt on the same row, the case a real prompt cannot produce
    // reliably. The script stands in for a shell and keeps the PTY open.
    let script = "printf '\\033]133;C\\007'; printf x; \
                  printf '\\033]133;D;0\\007'; printf 'prompt> '; read _";
    let mut command = Command::new("bash");
    command.args(["--noprofile", "--norc", "-c", script]);
    let session = Session::start(command, 80, 8).unwrap();
    wait(&session, |s| text(s).contains("xprompt>"));

    let output = session.copy_output().recv_blocking().unwrap().unwrap();
    assert_eq!(output.text, "x");

    // The selection ends on the output cell, not on the prompt cell.
    let selection = session.select_output().recv_blocking().unwrap().unwrap();
    let (first, first_col, last, last_col) = (
        selection.first,
        selection.col,
        selection.last,
        selection.end_col,
    );
    assert_eq!((first, first_col), (last, 0));
    assert_eq!(last_col, 0);

    // Reflow keeps the finish cell on the output side of the boundary.
    session.resize(8, 8);
    let output = session.copy_output().recv_blocking().unwrap().unwrap();
    assert_eq!(output.text, "x");

    session.send(b"\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn selecting_the_last_output_reports_its_rows() {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "prompt> ");
    let session = Session::start(command, 80, 4).unwrap();
    wait(&session, |s| text(s).contains("prompt>"));
    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("prompt>").count() >= 2);

    let seq = session.snapshot().command.seq;
    session.send(b"printf 'one\\ntwo\\n'\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    let output = session.copy_output().recv_blocking().unwrap().unwrap();
    assert_eq!(output.text, "one\ntwo");
    let selection = session.select_output().recv_blocking().unwrap().unwrap();
    let (first, col, last, last_col) = (
        selection.first,
        selection.col,
        selection.last,
        selection.end_col,
    );
    assert_eq!(col, 0);
    // A trailing newline makes the last output row run to the row end.
    assert_eq!(last_col, 79);
    assert_eq!(last - first, 1);
    let frame = wait(&session, |s| {
        text(s).contains("one") && text(s).contains("two")
    });
    let row_text = |row: usize| {
        frame.lines[row]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>()
    };
    assert!(row_text(first).contains("one"), "{first}");
    assert!(row_text(last).contains("two"), "{last}");

    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn sourced_zsh_hook_publishes_command_results() {
    let mut command = Command::new("zsh");
    command.args(["-f", "-i"]);
    let Ok(session) = Session::start(command, 80, 8) else {
        return;
    };
    session.send(format!("source {}\r", integration_path("rterm.zsh").display()).into_bytes());
    session.send(b"false\r".to_vec());
    let failed = wait(&session, |s| s.command.status == CommandStatus::Failure);
    assert_eq!(failed.command.exit_code, Some(1));
    let seq = failed.command.seq;
    session.send(b"true\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn nushell_publishes_command_results_out_of_the_box() {
    // Nushell emits OSC 133 by default. No integration file is needed.
    let mut command = Command::new("nu");
    command.arg("-i");
    let Ok(session) = Session::start(command, 80, 8) else {
        return;
    };
    // `^false` runs the external false; `false` is a boolean in nu.
    session.send(b"^false\r".to_vec());
    let failed = wait(&session, |s| s.command.status == CommandStatus::Failure);
    assert_eq!(failed.command.exit_code, Some(1));
    let seq = failed.command.seq;
    session.send(b"^echo nu-mark\r".to_vec());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn explicit_spawn_keeps_literal_arguments_and_environment() {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            "printf '%s\\n' \"$RTERM_TEST_VALUE\" \"$@\"",
            "sh",
            "",
            "-x",
            "a b",
            "héllo",
        ])
        .env("RTERM_TEST_VALUE", "value with spaces");
    let session = Session::spawn_command(command, 80, 10).unwrap();
    wait(&session, |s| text(s).contains("héllo"));
    let frame = session.snapshot();
    let output = text(&frame);
    assert!(output.contains("value with spaces"), "{output}");
    assert!(output.contains("-x"), "{output}");
    assert!(output.contains("a b"), "{output}");
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

fn last_output_session(command_lines: usize, scrollback_lines: usize) -> Session {
    let mut command = Command::new("bash");
    command
        .args(["--noprofile", "--norc", "-i"])
        .env_remove("BASH_ENV")
        .env_remove("PROMPT_COMMAND")
        .env("INPUTRC", "/dev/null")
        .env("HISTFILE", "/dev/null")
        .env("PS1", "p> ");
    let options = SessionOptions {
        scrollback_lines,
        scrollback_bytes: 1 << 22,
        ..Default::default()
    };
    let session = Session::spawn_command_with(command, 40, 4, &options).unwrap();
    wait(&session, |s| text(s).contains("p>"));
    session.send(format!("source {}\r", integration_path("rterm.bash").display()).into_bytes());
    wait(&session, |s| text(s).matches("p>").count() >= 2);
    let seq = session.snapshot().command.seq;
    session.send(format!("seq 1 {command_lines}\r").into_bytes());
    wait(&session, |s| {
        s.command.seq > seq && s.command.status == CommandStatus::Success
    });
    session
}

#[test]
fn output_larger_than_the_scrollback_falls_back_to_the_retained_tail() {
    // The start of the range is pruned before the command finishes, so
    // the tracked start anchor dies. Copy and select fall back to the
    // rows that survive: the oldest retained row through the end of the
    // output, marked as partial. The export always keeps the tail.
    let session = last_output_session(5000, 1000);
    let copied = session
        .copy_output()
        .recv_blocking()
        .unwrap()
        .expect("the retained tail stays copyable");
    assert!(copied.partial);
    assert!(copied.text.contains("5000"), "{:?}", copied.text);
    assert_ne!(copied.text.lines().next(), Some("1"), "{:?}", copied.text);
    let selected = session
        .select_output()
        .recv_blocking()
        .unwrap()
        .expect("the retained tail stays selectable");
    assert!(selected.partial);
    assert_eq!(selected.first, 0);
    let exported = session
        .export_scrollback()
        .recv_blocking()
        .unwrap()
        .expect("export keeps the retained tail");
    assert!(exported.contains("5000"), "{exported}");
    session.send(b"exit\r".to_vec());
    wait(&session, |s| s.exited);
}

#[test]
fn output_within_the_scrollback_survives_across_sizes() {
    // The boundary is the budget, not a fixed row count: a command that
    // stays inside the retained history keeps a fully usable range.
    for &(rows, budget) in &[(50, 1000usize), (300, 1000), (500, 2000)] {
        let session = last_output_session(rows, budget);
        let copied = session
            .copy_output()
            .recv_blocking()
            .unwrap()
            .expect("output is available inside the budget");
        assert!(
            copied.text.contains(&format!("{rows}")),
            "{:?}",
            copied.text
        );
        assert!(!copied.partial);
        let selected = session
            .select_output()
            .recv_blocking()
            .unwrap()
            .expect("output is selectable inside the budget");
        assert!(selected.first <= selected.last);
        assert!(!selected.partial);
        session.send(b"exit\r".to_vec());
        wait(&session, |s| s.exited);
    }
}

/// Renders the same text the pane would copy from a selection: the cells
/// within [first,last]x[col..end_col] of the viewport, trimmed per line.
fn visible_slice(
    frame: &Snapshot,
    first: usize,
    col: usize,
    last: usize,
    end_col: usize,
) -> String {
    let mut lines = Vec::new();
    for (row_index, line) in frame
        .lines
        .iter()
        .enumerate()
        .skip(first)
        .take_while(|(row, _)| *row <= last)
    {
        let left = if row_index == first { col } else { 0 };
        let right = if row_index == last {
            end_col
        } else {
            line.len().saturating_sub(1)
        };
        let text: String = line
            .iter()
            .enumerate()
            .filter(|(cell_col, _)| *cell_col >= left && *cell_col <= right)
            .map(|(_, cell)| cell.text.as_str())
            .collect();
        lines.push(text.trim_end().to_owned());
    }
    lines.join("\n")
}

#[test]
fn select_output_visible_selection_matches_the_copied_text() {
    // A 40-column grid keeps the echoed command on one row and wraps the
    // output payload onto several physical rows.
    let options = SessionOptions::default();
    let mut vt = Vt::with_options(Size::new(40, 6, 1, 1), &options).unwrap();
    let mut history = super::history::History::default();
    vt.write(b"prompt> cmd\r\n").unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandStart,
        vt.cursor().ok(),
        &mut vt,
    );
    vt.write(b"line one\r\nlong-payload-that-wraps-and-more-content-to-wrap")
        .unwrap();
    history.on_marker(
        super::command::MarkerKind::CommandFinish(Some(0)),
        vt.cursor().ok(),
        &mut vt,
    );
    let copied = history.last_output(&mut vt).unwrap().unwrap();
    assert!(copied.text.contains("line one"), "{copied:?}");
    assert!(copied.text.contains("long-payload"), "{copied:?}");
    let selection = history.select_output(&mut vt).unwrap().unwrap();
    let mut frame = Snapshot::default();
    vt.update(&mut frame).unwrap();
    let rows = frame.lines.len();
    let cols = frame.lines.first().map(|line| line.len()).unwrap_or(0);
    let first = selection.first.min(rows.saturating_sub(1));
    let last = selection.last.min(rows.saturating_sub(1));
    let col = selection.col.min(cols.saturating_sub(1));
    let end_col = selection.end_col.min(cols.saturating_sub(1));
    let visible = visible_slice(&frame, first, col, last, end_col);
    assert_eq!(
        visible, copied.text,
        "the visible selection and the copied output must match"
    );
}

#[test]
fn export_joins_soft_wrapped_rows_into_logical_lines() {
    let options = SessionOptions::default();
    let mut vt = Vt::with_options(Size::new(40, 6, 1, 1), &options).unwrap();
    vt.write(b"hello-world-hello-world-hello-world-hello-world\r\nsecond\r\n")
        .unwrap();
    let mut buf = Vec::new();
    let exported = vt.scrollback(&mut buf).unwrap().to_owned();
    assert!(
        exported
            .lines()
            .any(|line| line == "hello-world-hello-world-hello-world-hello-world"),
        "soft-wrapped rows must be joined, got {exported:?}"
    );
    assert!(
        exported.lines().any(|line| line == "second"),
        "{exported:?}"
    );
    assert!(!exported.contains("\n\n"), "{exported:?}");
    assert_eq!(
        exported.trim().lines().last(),
        Some("second"),
        "{exported:?}"
    );
}

#[test]
fn export_keeps_the_retained_tail_under_a_line_budget() {
    // The line budget prunes whole rows. The retained tail is what the
    // export can offer, and no trailing blank rows come along.
    let options = SessionOptions {
        scrollback_lines: 20,
        ..Default::default()
    };
    let mut vt = Vt::with_options(Size::new(40, 6, 1, 1), &options).unwrap();
    for i in 0..2000 {
        vt.write(format!("row-{i:04}-xxxxxxxxxx\r\n").as_bytes())
            .unwrap();
    }
    let total = vt.position().unwrap().0;
    assert!(total < 2000, "the budget must prune: {total}");
    let mut buf = Vec::new();
    let exported = vt.scrollback(&mut buf).unwrap().to_owned();
    assert!(exported.contains("row-1999-xxxxxxxxxx"), "{exported:?}");
    assert!(!exported.contains("row-0000-xxxxxxxxxx"), "{exported:?}");
    assert!(!exported.contains("\n\n"), "{exported:?}");
    assert_eq!(
        exported.trim().lines().last(),
        Some("row-1999-xxxxxxxxxx"),
        "{exported:?}"
    );
}

#[test]
fn successive_resizes_report_independently() {
    // The mode 2048 report is per resize call: a second resize returns its
    // own report, and a write after the second resize still works.
    let mut vt = terminal();
    vt.write(b"\x1b[?2048h").unwrap();
    let first = vt.resize(Size::new(20, 5, 7, 13)).unwrap().to_owned();
    assert!(first.starts_with(b"\x1b["), "{first:?}");
    let second = vt.resize(Size::new(40, 9, 7, 13)).unwrap().to_owned();
    assert!(second.starts_with(b"\x1b["), "{second:?}");
    assert_ne!(first, second);
    assert_eq!(vt.write(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
}

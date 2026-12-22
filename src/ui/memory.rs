//! Memory panel: a compact, self-contained overlay that reports the
//! focused pane's foreground RSS, rterm's own RSS, and GPU memory.
//! Everything that reads procfs happens off the UI thread; the panel shows
//! an explicit unavailable state when a value cannot be read.
use super::{
    PaneId, Workspace,
    notebook::{GUTTER, STATUS},
};
use gpui::{prelude::*, *};

/// Snapshot of the memory at the moment the panel was opened. The rterm
/// and GPU values load once, off-thread; nothing is read on the UI thread.
#[derive(Clone, Debug)]
pub(super) struct MemoryPanel {
    /// Pane the snapshot belongs to. Hidden once the focus moves.
    pub(super) pane: PaneId,
    /// Foreground process name at snapshot time.
    pub(super) process_name: String,
    /// Foreground process resident memory in kB, when known.
    pub(super) process_rss_kib: Option<u64>,
    /// rterm process resident memory in kB, once the off-thread read lands.
    pub(super) self_rss_kib: Option<u64>,
    /// GPU VRAM reported by the DRM driver in KiB, when /proc/self/fdinfo
    /// reports it. Duplicated client records are skipped.
    pub(super) gpu_vram_kib: Option<u64>,
}

/// Reads rterm's own RSS from /proc/self/status. Blocking I/O: call from
/// an off-thread task, never from the UI thread.
fn read_self_vm_rss() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_vm_rss(&status)
}

/// Parses the VmRSS line from a /proc/self/status dump.
///
/// The kernel prints `VmRSS:\t <n> kB`; anything else is ignored.
fn parse_vm_rss(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

/// Parses one /proc/self/fdinfo record. Returns the (pdev, client id,
/// drm-memory-vram) tuple when every field is present.
fn parse_drm_fdinfo(text: &str) -> Option<(String, u32, u64)> {
    let mut pdev: Option<String> = None;
    let mut client_id: Option<u32> = None;
    let mut vram: Option<u64> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("drm-pdev:") {
            let rest = rest.trim();
            if !rest.is_empty() {
                pdev = Some(rest.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("drm-client-id:") {
            client_id = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("drm-memory-vram:") {
            vram = rest.split_whitespace().next().and_then(|n| n.parse().ok());
        }
    }
    Some((pdev?, client_id?, vram?))
}

/// Sums one parsed record per unique (drm-pdev, drm-client-id) pair.
/// Duplicated client records are skipped. Unavailable when nothing is
/// reported.
fn sum_gpu_vram(records: impl IntoIterator<Item = (String, u32, u64)>) -> Option<u64> {
    let mut total = 0u64;
    let mut seen: std::collections::HashSet<(String, u32)> = std::collections::HashSet::new();
    let mut found = false;
    for (pdev, client_id, vram) in records {
        if seen.insert((pdev, client_id)) {
            total += vram;
            found = true;
        }
    }
    found.then_some(total)
}

/// Reads GPU VRAM reported by /proc/self/fdinfo. Blocking I/O: call from
/// an off-thread task, never from the UI thread.
fn read_gpu_vram_kib() -> Option<u64> {
    let mut records = Vec::new();
    let entries = std::fs::read_dir("/proc/self/fd").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(text) = std::fs::read_to_string(format!("/proc/self/fdinfo/{name}")) else {
            continue;
        };
        if let Some(record) = parse_drm_fdinfo(&text) {
            records.push(record);
        }
    }
    sum_gpu_vram(records)
}

/// One label/value row inside the panel. The label is muted, the value
/// is ink. Both use tabular figures.
fn memory_row(label: &str, value: &str) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .font_features(FontFeatures::new([(
            FontFeatureTag::expect_valid(*b"tnum"),
            1,
        )]))
        .text_color(rgb(0x4d5054))
        .child(div().flex_1().child(label.to_owned()))
        .child(
            div()
                .flex_none()
                .text_color(rgb(0x2e3436))
                .child(value.to_owned()),
        )
}

impl Workspace {
    /// Toggles the compact memory overlay for the focused pane.
    ///
    /// Clicking the button again closes the panel; opening it snapshots
    /// the foreground process immediately and fetches rterm's own RSS
    /// off the UI thread via the background executor. The panel is
    /// stable while the focus is on the same pane and hides when the
    /// focus moves.
    pub(super) fn toggle_memory_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.memory_panel.as_ref()
            && panel.pane == self.active
        {
            if self.footer_motion.target() > 0. {
                self.footer_motion
                    .animate_to(0., self.settings.reduce_motion);
            } else {
                self.footer_motion
                    .animate_to(1., self.settings.reduce_motion);
            }
            cx.notify();
            return;
        }
        self.footer_motion
            .animate_to(1., self.settings.reduce_motion);
        self.branch_panel = None;
        let pane = self.current();
        let (process_name, process_rss_kib) = {
            let pane = pane.read(cx);
            pane.frame()
                .and_then(|frame| {
                    frame
                        .foreground
                        .as_ref()
                        .map(|process| (process.name.clone(), process.rss_kib))
                })
                .unwrap_or_else(|| ("no foreground process".into(), None))
        };

        let pane_id = self.active;
        self.memory_panel = Some(MemoryPanel {
            pane: pane_id,
            process_name,
            process_rss_kib,
            self_rss_kib: None,
            gpu_vram_kib: None,
        });
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let self_rss_kib = read_self_vm_rss();
            let gpu_vram_kib = read_gpu_vram_kib();
            (self_rss_kib, gpu_vram_kib)
        });
        cx.spawn(async move |this, cx| {
            let (self_rss_kib, gpu_vram_kib) = task.await;
            let _ = this.update(cx, |view, cx| {
                if let Some(panel) = view.memory_panel.as_mut()
                    && panel.pane == pane_id
                {
                    panel.self_rss_kib = self_rss_kib;
                    panel.gpu_vram_kib = gpu_vram_kib;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Absolute-positioned compact overlay above the footer, or `None`
    /// when the snapshot belongs to another pane. All GPU memory stays
    /// when /proc/self/fdinfo reports it, unavailable otherwise.
    pub(super) fn memory_panel_element(
        &self,
        progress: f32,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let panel = self.memory_panel.as_ref()?;
        if panel.pane != self.active {
            return None;
        }
        let foreground = match panel.process_rss_kib {
            Some(kib) => format!("{} · {:.1} MiB", panel.process_name, kib as f64 / 1024.),
            None => panel.process_name.clone(),
        };
        let self_rss = panel
            .self_rss_kib
            .map(|kib| format!("{:.1} MiB", kib as f64 / 1024.))
            .unwrap_or_else(|| "reading…".into());
        let gpu_vram = panel
            .gpu_vram_kib
            .map(|kib| format!("{:.1} MiB", kib as f64 / 1024.))
            .unwrap_or_else(|| "unavailable".into());
        let base = div()
            .id("memory-panel")
            .aria_label(format!("Memory for {}", panel.process_name))
            .role(Role::Dialog)
            .absolute()
            .bottom(px(STATUS + 8.))
            .right(px(GUTTER))
            .w(px(280.))
            .max_h(px(220.))
            .rounded(px(16.))
            .p(px(12.))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(rgb(0x2e3436));
        let content_opacity = if self.settings.reduce_motion {
            progress
        } else if progress >= 0.92 {
            1.
        } else {
            0.
        };
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .opacity(content_opacity)
            .child(memory_row("Foreground", &foreground))
            .child(memory_row("rterm", &self_rss))
            .child(memory_row("GPU", &gpu_vram));
        Some(self.panel_surface(base, progress, true, cx).child(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_drm_fdinfo, parse_vm_rss, sum_gpu_vram};

    #[test]
    fn parses_drm_records() {
        let text =
            "flags: 02\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 1\ndrm-memory-vram: 115343 KiB\n";
        assert_eq!(
            parse_drm_fdinfo(text),
            Some(("0000:00:02.0".to_owned(), 1, 115343))
        );
    }

    #[test]
    fn ignores_unrelated_lines() {
        let text = "flags: 02\npos: 0\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 7\ndrm-memory-vram: 4000 KiB\n";
        assert_eq!(
            parse_drm_fdinfo(text),
            Some(("0000:00:02.0".to_owned(), 7, 4000))
        );
    }

    #[test]
    fn requires_every_field() {
        assert_eq!(parse_drm_fdinfo("flags: 02\n"), None);
        assert_eq!(parse_drm_fdinfo("drm-pdev: 0000:00:02.0\n"), None);
        assert_eq!(
            parse_drm_fdinfo("drm-pdev: 0000:00:02.0\ndrm-client-id: 1\n"),
            None
        );
        assert_eq!(
            parse_drm_fdinfo(
                "drm-pdev: 0000:00:02.0\ndrm-client-id: 1\ndrm-memory-vram: notanumber\n"
            ),
            None
        );
    }

    #[test]
    fn sums_each_unique_pair_once() {
        let records = vec![
            ("0000:00:02.0".to_owned(), 1, 100),
            ("0000:00:02.0".to_owned(), 1, 200),
            ("0000:00:03.0".to_owned(), 2, 300),
        ];
        assert_eq!(sum_gpu_vram(records), Some(400));
    }

    #[test]
    fn reports_nothing_when_nothing_is_reported() {
        assert_eq!(sum_gpu_vram(Vec::<(String, u32, u64)>::new()), None);
    }

    #[test]
    fn parses_vm_rss() {
        assert_eq!(parse_vm_rss("VmRSS:\t    12345 kB\n"), Some(12345));
        assert_eq!(parse_vm_rss("NoVmRSS: 12345 kB\n"), None);
    }

    #[test]
    fn parses_vm_rss_kib() {
        let status = "Name:\trterm\nVmRSS:\t 4188 kB\nVmStk:\t 128 kB\n";
        assert_eq!(parse_vm_rss(status), Some(4188));
    }

    #[test]
    fn ignores_other_vm_lines() {
        let status = "VmPeak:\t 99999 kB\nVmRSS:\t 42 kB\nVmStk:\t 1 kB\n";
        assert_eq!(parse_vm_rss(status), Some(42));
    }

    #[test]
    fn missing_vm_rss_returns_none() {
        assert_eq!(parse_vm_rss("Name:\trterm\nVmPeak:\t 1 kB\n"), None);
    }

    #[test]
    fn malformed_vm_rss_returns_none() {
        assert_eq!(parse_vm_rss("VmRSS:\tnot-a-number kB\n"), None);
    }

    #[test]
    fn vm_rss_with_extra_whitespace_still_parses() {
        assert_eq!(parse_vm_rss("VmRSS:\t 4188 kB\n"), Some(4188));
    }
}

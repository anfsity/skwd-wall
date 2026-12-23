use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MonitorRect {
    pub name: String,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl MonitorRect {
    pub(super) fn width(&self) -> i32 {
        (self.right - self.left).max(1)
    }

    pub(super) fn height(&self) -> i32 {
        (self.bottom - self.top).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct VideoPlacement {
    /// Normalized source crop `[left, top, right, bottom]` in `0.0..=1.0`.
    pub src: [f32; 4],
    /// Destination pixel rectangle `[left, top, right, bottom]` in swapchain coordinates.
    pub dst: [i32; 4],
}

pub(super) fn compute_placements(
    video_w: u32,
    video_h: u32,
    fill_mode: &str,
    fill_modes: &HashMap<String, String>,
    virtual_size: (i32, i32),
    monitors: &[MonitorRect],
) -> Vec<VideoPlacement> {
    let global_mode = fill_mode.trim().to_ascii_lowercase();
    let has_per_monitor = monitors.iter().any(|mon| {
        fill_modes.get(&mon.name).is_some_and(|m| !m.trim().is_empty())
    });
    if (global_mode == "span" && !has_per_monitor) || monitors.is_empty() {
        let full = MonitorRect {
            name: String::new(),
            left: 0,
            top: 0,
            right: virtual_size.0.max(1),
            bottom: virtual_size.1.max(1),
        };
        return vec![place_in_rect(video_w, video_h, "fill", &full)];
    }

    monitors
        .iter()
        .map(|mon| {
            let effective = fill_modes
                .get(&mon.name)
                .map(|m| m.trim().to_ascii_lowercase())
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| global_mode.clone());
            place_in_rect(video_w, video_h, &effective, mon)
        })
        .collect()
}

fn place_in_rect(video_w: u32, video_h: u32, mode: &str, target: &MonitorRect) -> VideoPlacement {
    let dst_full = [target.left, target.top, target.right, target.bottom];
    if video_w == 0 || video_h == 0 {
        return VideoPlacement { src: [0.0, 0.0, 1.0, 1.0], dst: dst_full };
    }

    let vw = f64::from(video_w);
    let vh = f64::from(video_h);
    let tw = f64::from(target.width());
    let th = f64::from(target.height());

    match mode {
        "stretch" => VideoPlacement { src: [0.0, 0.0, 1.0, 1.0], dst: dst_full },
        "fit" | "contain" => {
            let scale = (tw / vw).min(th / vh);
            let rw = (vw * scale).round().clamp(1.0, tw) as i32;
            let rh = (vh * scale).round().clamp(1.0, th) as i32;
            let dx = target.left + (target.width() - rw) / 2;
            let dy = target.top + (target.height() - rh) / 2;
            VideoPlacement {
                src: [0.0, 0.0, 1.0, 1.0],
                dst: [dx, dy, dx + rw, dy + rh],
            }
        }
        "center" | "centre" | "no" => {
            let (src_l, src_r, dst_l, dst_r) =
                center_axis(video_w as i32, target.left, target.right);
            let (src_t, src_b, dst_t, dst_b) =
                center_axis(video_h as i32, target.top, target.bottom);
            VideoPlacement {
                src: [src_l, src_t, src_r, src_b],
                dst: [dst_l, dst_t, dst_r, dst_b],
            }
        }
        // Default: "fill" / "cover" — crop overflow symmetrically so zero distortion and zero bars.
        _ => {
            let vid_aspect = vw / vh;
            let target_aspect = tw / th;
            if vid_aspect > target_aspect {
                let visible_w = (target_aspect / vid_aspect).clamp(0.0, 1.0) as f32;
                let margin = (1.0 - visible_w) * 0.5;
                VideoPlacement { src: [margin, 0.0, 1.0 - margin, 1.0], dst: dst_full }
            } else {
                let visible_h = (vid_aspect / target_aspect).clamp(0.0, 1.0) as f32;
                let margin = (1.0 - visible_h) * 0.5;
                VideoPlacement { src: [0.0, margin, 1.0, 1.0 - margin], dst: dst_full }
            }
        }
    }
}

fn center_axis(video_len: i32, target_start: i32, target_end: i32) -> (f32, f32, i32, i32) {
    let target_len = (target_end - target_start).max(1);
    if video_len <= target_len {
        let start = target_start + (target_len - video_len) / 2;
        (0.0, 1.0, start, start + video_len)
    } else {
        let visible = (f64::from(target_len) / f64::from(video_len)).clamp(0.0, 1.0) as f32;
        let margin = (1.0 - visible) * 0.5;
        (margin, 1.0 - margin, target_start, target_end)
    }
}

pub(super) fn parse_clear_color(hex: &str) -> [f32; 4] {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        )
    {
        return [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0];
    }
    [0.0, 0.0, 0.0, 1.0]
}

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod tests;

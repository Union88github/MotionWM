//! What the compute shader does with samples, for the CPU.

use super::TileCell;

pub(super) fn scrgb_to_bgra(rgba: [u16; 4], scale: f32) -> [u8; 4] {
    fn positive_half(bits: u16) -> f32 {
        match bits >> 10 {
            0 => f32::from(bits) * 2.0_f32.powi(-24),
            1..=30 => f32::from_bits((u32::from(bits) << 13) + ((127 - 15) << 23)),
            31 if bits == 0x7c00 => f32::INFINITY,
            _ => 0.0,
        }
    }

    let srgb = |channel| {
        let linear = (positive_half(channel) * scale).min(1.0);
        let encoded = if linear <= 0.0031308 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round_ties_even() as u8
    };
    let [red, green, blue, alpha] = rgba;
    [
        srgb(blue),
        srgb(green),
        srgb(red),
        (positive_half(alpha) * 255.0).round_ties_even() as u8,
    ]
}

pub(super) fn summarize_2x2_to_cell(px: [[u8; 4]; 4]) -> TileCell {
    let mut op = 0u32;
    let mut nb = 0u32;
    let mut sum = [0u32; 4];
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    let mut edges = 0u16;
    for &[b, g, r, a] in &px {
        sum[3] += u32::from(a);
        if a > 0 {
            op += 1;
            if (b | g | r) != 0 {
                nb += 1;
            }
            sum[0] += u32::from(b);
            sum[1] += u32::from(g);
            sum[2] += u32::from(r);
            min_c[0] = min_c[0].min(b);
            min_c[1] = min_c[1].min(g);
            min_c[2] = min_c[2].min(r);
            max_c[0] = max_c[0].max(b);
            max_c[1] = max_c[1].max(g);
            max_c[2] = max_c[2].max(r);
        }
    }
    for (a, b) in [(0, 1), (2, 3), (0, 2), (1, 3)] {
        let diff = px[a][0]
            .abs_diff(px[b][0])
            .max(px[a][1].abs_diff(px[b][1]))
            .max(px[a][2].abs_diff(px[b][2]));
        if diff >= 10 {
            edges += 1;
        }
    }
    // Scale 4-sample counts to 36-sample equivalent so downstream ratios match compute shader.
    let op36 = (op * 9) as u16;
    let nb36 = (nb * 9) as u16;
    let avg = [
        sum[0].checked_div(op).unwrap_or(0) as u8,
        sum[1].checked_div(op).unwrap_or(0) as u8,
        sum[2].checked_div(op).unwrap_or(0) as u8,
        if op > 0 { (sum[3] / 4) as u8 } else { 0 },
    ];
    let spread = if op > 0 {
        u16::from(
            (max_c[0] - min_c[0])
                .max(max_c[1] - min_c[1])
                .max(max_c[2] - min_c[2]),
        )
    } else {
        0
    };
    let mx = avg[0].max(avg[1]).max(avg[2]);
    let mn = avg[0].min(avg[1]).min(avg[2]);
    TileCell::from_stats(op36, nb36, edges * 4, spread, avg, mn, mx, mx - mn)
}

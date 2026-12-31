//! Regression tests for reading QR codes from webcam frames.
//!
//! The frames are synthesized: a QR code on a screen, seen by a 1080p webcam
//! with perspective, lens distortion, blur, the screen's pixel grid, glare and
//! noise. The payloads are invented. `rqrr`, which aperture used before,
//! failed to decode the pixel grid, small and noisy ones.

// The renderer moves between pixel indexes and coordinates throughout.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names
)]

use matrix_sdk::{
    authentication::oauth::qrcode::QrCodeData, encryption::verification::QrVerificationData,
};
use qrcode::{Color, EcLevel, QrCode};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;

/// A small deterministic random generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn range(&mut self, min: f64, max: f64) -> f64 {
        min + (self.next() >> 11) as f64 / (1_u64 << 53) as f64 * (max - min)
    }

    fn gaussian(&mut self) -> f64 {
        let (u, v) = (self.range(1e-9, 1.0), self.range(0.0, 1.0));
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// Append a length-prefixed field.
fn push_field(out: &mut Vec<u8>, field: &[u8]) {
    let len = u16::try_from(field.len()).expect("field is short");
    out.extend(len.to_be_bytes());
    out.extend(field);
}

/// The payload of a sign-in code, as defined in MSC4108.
fn login_payload(rng: &mut Rng) -> Vec<u8> {
    let mut payload = b"MATRIX\x02\x04".to_vec();
    payload.extend((0..32).map(|_| rng.next() as u8));
    push_field(
        &mut payload,
        b"https://rendezvous.example.org/_matrix/client/rendezvous/01JEXAMPLE0000000000000000",
    );
    push_field(&mut payload, b"example.org");
    payload
}

/// The payload of a verification code.
fn verification_payload(rng: &mut Rng) -> Vec<u8> {
    // The keys have to be points on the curve: use the Ed25519 base point.
    let mut key = [0x66; 32];
    key[0] = 0x58;

    let mut payload = b"MATRIX\x02\x00".to_vec();
    push_field(&mut payload, b"AbCdEfGhIjKlMnOpQrStUvWxYz012345");
    payload.extend(key);
    payload.extend(key);
    payload.extend((0..24).map(|_| rng.next() as u8));
    payload
}

/// How the code is seen by the camera.
#[derive(Clone, Copy, Debug)]
struct Shot {
    /// The side of the symbol, in frame pixels.
    size: f64,
    /// The out-of-plane tilt around both axes, in degrees.
    tilt: (f64, f64),
    /// The in-plane rotation, in degrees.
    roll: f64,
    /// The sigma of the optical blur, in pixels.
    blur: f64,
    /// The sigma of the sensor noise, in grey levels.
    noise: f64,
    /// The grey levels of the dark and light modules.
    contrast: (f64, f64),
    /// The darkness of the gaps between screen pixels, from 0 to 1.
    pixel_grid: f64,
    /// The peak of the glare spot, in grey levels.
    glare: f64,
    /// The radial distortion coefficient of the lens.
    distortion: f64,
    /// Where the symbol is, from the centre of the frame, in pixels. A lens
    /// bends a symbol more unevenly the further off centre it is.
    offset: (f64, f64),
}

impl Default for Shot {
    fn default() -> Self {
        Self {
            size: 520.0,
            tilt: (0.0, 0.0),
            roll: 3.0,
            blur: 0.7,
            noise: 3.0,
            contrast: (40.0, 210.0),
            pixel_grid: 0.0,
            glare: 0.0,
            distortion: 0.0,
            offset: (0.0, 0.0),
        }
    }
}

/// Render the greyscale webcam frame of a screen showing the given data.
fn render(data: &[u8], level: EcLevel, shot: Shot, rng: &mut Rng) -> Vec<u8> {
    const FOCAL_LENGTH: f64 = 1400.0;
    const SAMPLES: u32 = 3;

    let code = QrCode::with_error_correction_level(data, level).expect("data fits in a QR code");
    let side = code.width();
    let modules = code.to_colors();

    let (sin_x, cos_x) = shot.tilt.0.to_radians().sin_cos();
    let (sin_y, cos_y) = shot.tilt.1.to_radians().sin_cos();
    let (sin_z, cos_z) = shot.roll.to_radians().sin_cos();
    let distance = FOCAL_LENGTH / (shot.size / side as f64);
    // The first two columns of the rotation matrix.
    let r = [
        [cos_z * cos_y, cos_z * sin_y * sin_x - sin_z * cos_x],
        [sin_z * cos_y, sin_z * sin_y * sin_x + cos_z * cos_x],
        [-sin_y, cos_y * sin_x],
    ];
    let phase = (rng.range(0.0, 1.0), rng.range(0.0, 1.0));

    // The grey level seen at the given point of the frame.
    let sample = |x: f64, y: f64| {
        let (x, y) = (x - WIDTH as f64 / 2.0, y - HEIGHT as f64 / 2.0);
        let k = 1.0 + shot.distortion * (x * x + y * y) / (960.0 * 960.0);
        let (x, y) = (x * k - shot.offset.0, y * k - shot.offset.1);
        // Intersect the ray with the screen, in module coordinates.
        let a = FOCAL_LENGTH * r[0][0] - x * r[2][0];
        let b = FOCAL_LENGTH * r[0][1] - x * r[2][1];
        let c = FOCAL_LENGTH * r[1][0] - y * r[2][0];
        let d = FOCAL_LENGTH * r[1][1] - y * r[2][1];
        let det = a * d - b * c;
        let u = (x * distance * d - b * y * distance) / det + side as f64 / 2.0;
        let v = (a * y * distance - x * distance * c) / det + side as f64 / 2.0;

        let within = |t: f64, margin: f64| t >= -margin && t < side as f64 + margin;
        let mut level = if within(u, 4.0) && within(v, 4.0) {
            let dark = u >= 0.0
                && v >= 0.0
                && u < side as f64
                && v < side as f64
                && modules[v as usize * side + u as usize] == Color::Dark;
            let level = if dark {
                shot.contrast.0
            } else {
                shot.contrast.1
            };
            // Six screen pixels per module, each with a dark edge.
            if (u * 6.0 + phase.0).rem_euclid(1.0) < 0.25
                || (v * 6.0 + phase.1).rem_euclid(1.0) < 0.25
            {
                level * (1.0 - shot.pixel_grid)
            } else {
                level
            }
        } else {
            110.0
        };
        let du = u / side as f64 - 0.7;
        let dv = v / side as f64 - 0.3;
        level += shot.glare * (-(du * du + dv * dv) / 0.08).exp();
        level
    };

    let mut frame = vec![0.0; WIDTH * HEIGHT];
    for (i, pixel) in frame.iter_mut().enumerate() {
        let (x, y) = ((i % WIDTH) as f64, (i / WIDTH) as f64);
        let mut sum = 0.0;
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                sum += sample(
                    x + (f64::from(sx) + 0.5) / f64::from(SAMPLES),
                    y + (f64::from(sy) + 0.5) / f64::from(SAMPLES),
                );
            }
        }
        *pixel = sum / f64::from(SAMPLES * SAMPLES);
    }

    // A separable Gaussian blur.
    let radius = (shot.blur * 3.0).ceil() as isize;
    let mut kernel = (-radius..=radius)
        .map(|i| (-((i * i) as f64) / (2.0 * shot.blur * shot.blur)).exp())
        .collect::<Vec<_>>();
    let total: f64 = kernel.iter().sum();
    for weight in &mut kernel {
        *weight /= total;
    }

    for (stride, len) in [(1, WIDTH), (WIDTH, HEIGHT)] {
        let source = frame.clone();
        for (i, pixel) in frame.iter_mut().enumerate() {
            let position = (i / stride) % len;
            let start = i - position * stride;
            *pixel = kernel
                .iter()
                .zip(-radius..)
                .map(|(weight, offset)| {
                    let at = position.saturating_add_signed(offset).min(len - 1);
                    weight * source[start + at * stride]
                })
                .sum();
        }
    }

    frame
        .into_iter()
        .map(|level| (level + rng.gaussian() * shot.noise).clamp(0.0, 255.0) as u8)
        .collect()
}

/// The hard cases.
fn shots() -> [(&'static str, Shot); 7] {
    let base = Shot::default();
    [
        (
            "pincushion lens",
            Shot {
                distortion: 0.09,
                offset: (330.0, 140.0),
                ..base
            },
        ),
        (
            "barrel lens",
            Shot {
                distortion: -0.09,
                offset: (-330.0, 120.0),
                ..base
            },
        ),
        (
            "pixel grid",
            Shot {
                pixel_grid: 0.65,
                blur: 0.4,
                ..base
            },
        ),
        (
            "pixel grid and lens",
            Shot {
                pixel_grid: 0.5,
                distortion: 0.07,
                offset: (260.0, -110.0),
                ..base
            },
        ),
        (
            "tilt, glare and noise",
            Shot {
                tilt: (22.0, -18.0),
                glare: 90.0,
                noise: 9.0,
                distortion: 0.08,
                offset: (-300.0, -100.0),
                ..base
            },
        ),
        (
            "small and soft",
            Shot {
                size: 280.0,
                blur: 1.2,
                distortion: 0.09,
                offset: (420.0, 180.0),
                ..base
            },
        ),
        (
            "noisy and dim",
            Shot {
                noise: 22.0,
                contrast: (60.0, 160.0),
                ..base
            },
        ),
    ]
}

/// Assert that every hard frame of the given payload decodes byte for byte.
fn assert_decodes(payload: &[u8], rng: &mut Rng) {
    for (i, (name, shot)) in shots().into_iter().enumerate() {
        let level = if i % 2 == 0 { EcLevel::L } else { EcLevel::M };
        let frame = render(payload, level, shot, rng);
        let decoded = aperture::decode_qr_code(&frame, WIDTH as u32, HEIGHT as u32, WIDTH);

        assert_eq!(decoded.as_deref(), Some(payload), "{name}: {shot:?}");
    }
}

#[test]
fn hard_sign_in_codes_decode() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let payload = login_payload(&mut rng);
    QrCodeData::from_bytes(&payload).expect("payload is a valid sign-in code");

    assert_decodes(&payload, &mut rng);
}

#[test]
fn hard_verification_codes_decode() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let payload = verification_payload(&mut rng);
    QrVerificationData::from_bytes(&payload).expect("payload is a valid verification code");

    assert_decodes(&payload, &mut rng);
}

#[test]
fn rows_may_be_padded() {
    let mut rng = Rng(7);
    let payload = login_payload(&mut rng);
    let frame = render(&payload, EcLevel::M, Shot::default(), &mut rng);
    let padded = frame
        .chunks(WIDTH)
        .flat_map(|row| row.iter().copied().chain([0; 8]))
        .collect::<Vec<_>>();

    let decoded = aperture::decode_qr_code(&padded, WIDTH as u32, HEIGHT as u32, WIDTH + 8);
    assert_eq!(decoded, Some(payload));
    assert_eq!(aperture::decode_qr_code(&frame, 1920, 1081, 1920), None);
}

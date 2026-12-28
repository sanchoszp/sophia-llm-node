// Auto-generated Sophia v53.9 2D anime phoneme lip-sync + 5 rotating scenes + eye/brow expression metadata (432x432 canvas)
pub const CANVAS_SIZE: usize = 432;
pub const BASE_JPG: &[u8] = include_bytes!("avatars/lipsync_base.jpg");
pub const CAFE_JPG: &[u8] = include_bytes!("avatars/lipsync_cafe.jpg");
pub const BALCONY_JPG: &[u8] = include_bytes!("avatars/lipsync_balcony.jpg");
pub const SUNSET_JPG: &[u8] = include_bytes!("avatars/lipsync_sunset.jpg");
pub const BEDROOM_JPG: &[u8] = include_bytes!("avatars/lipsync_bedroom.jpg");

pub const CIRCLE_SCENES: &[(&str, &[u8])] = &[
    ("cyber_room", BASE_JPG),
    ("cozy_cafe", CAFE_JPG),
    ("neon_balcony", BALCONY_JPG),
    ("sunset_street", SUNSET_JPG),
    ("fairy_bedroom", BEDROOM_JPG),
];

pub const MOUTH_X: usize = 170;
pub const MOUTH_Y: usize = 195;
pub const MOUTH_W: usize = 91;
pub const MOUTH_H: usize = 77;

pub const EYE_X: usize = 128;
pub const EYE_Y: usize = 113;
pub const EYE_W: usize = 171;
pub const EYE_H: usize = 89;

pub const VISEME_A: &[u8] = include_bytes!("avatars/viseme_a.rgba");
pub const VISEME_O: &[u8] = include_bytes!("avatars/viseme_o.rgba");
pub const VISEME_E: &[u8] = include_bytes!("avatars/viseme_e.rgba");
pub const VISEME_S: &[u8] = include_bytes!("avatars/viseme_s.rgba");

pub const EYE_BLINK: &[u8] = include_bytes!("avatars/eye_blink.rgba");
pub const EYE_HAPPY: &[u8] = include_bytes!("avatars/eye_happy.rgba");
pub const EYE_SURPRISED: &[u8] = include_bytes!("avatars/eye_surprised.rgba");
pub const EYE_GLANCE: &[u8] = include_bytes!("avatars/eye_glance.rgba");

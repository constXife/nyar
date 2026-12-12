use nyar_core::{AttentionLevel, CardStatus, PhaseState};

/// Platform-agnostic RGBA color (0.0..=1.0), shared across COSMIC, SwiftUI, Kotlin, etc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn hex(hex: u32) -> Self {
        let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
        let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
        let b = (hex & 0xFF) as f32 / 255.0;
        Self { r, g, b, a: 1.0 }
    }

    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Brand,
    Danger,
    Warning,
    Success,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneColors {
    pub fg: Rgba,
    pub bg: Rgba,
    pub border: Rgba,
}

/// Unified nyar design tokens (Linear / Zed inspired), consumed by all native apps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeTokens {
    // Layered surfaces
    pub bg_canvas: Rgba,
    pub bg_sidebar: Rgba,
    pub bg_surface: Rgba,
    pub bg_elevated: Rgba,
    pub bg_subtle: Rgba,
    pub bg_active: Rgba,

    // Borders
    pub border_subtle: Rgba,
    pub border_strong: Rgba,

    // Text
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,

    // Semantic accents
    pub brand: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    pub success: Rgba,

    // Geometry
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
}

impl ThemeTokens {
    pub const fn dark() -> Self {
        let brand = Rgba::hex(0x7C6AF7);
        Self {
            bg_canvas: Rgba::hex(0x0E1015),
            bg_sidebar: Rgba::hex(0x11141B),
            bg_surface: Rgba::hex(0x151821),
            bg_elevated: Rgba::hex(0x1B1F2A),
            bg_subtle: Rgba::rgba(1.0, 1.0, 1.0, 0.045),
            bg_active: brand.with_alpha(0.18),

            border_subtle: Rgba::rgba(1.0, 1.0, 1.0, 0.07),
            border_strong: Rgba::rgba(1.0, 1.0, 1.0, 0.14),

            text_primary: Rgba::hex(0xECEEF4),
            text_secondary: Rgba::hex(0x9BA3B4),
            text_muted: Rgba::hex(0x6B7285),

            brand,
            danger: Rgba::hex(0xF25C5C),
            warning: Rgba::hex(0xF0B43C),
            success: Rgba::hex(0x3DD68C),

            radius_sm: 6.0,
            radius_md: 8.0,
            radius_lg: 10.0,
        }
    }

    pub const fn tone(&self, tone: Tone) -> ToneColors {
        match tone {
            Tone::Brand => ToneColors {
                fg: self.brand,
                bg: self.brand.with_alpha(0.16),
                border: self.brand.with_alpha(0.40),
            },
            Tone::Danger => ToneColors {
                fg: self.danger,
                bg: self.danger.with_alpha(0.15),
                border: self.danger.with_alpha(0.45),
            },
            Tone::Warning => ToneColors {
                fg: self.warning,
                bg: self.warning.with_alpha(0.15),
                border: self.warning.with_alpha(0.40),
            },
            Tone::Success => ToneColors {
                fg: self.success,
                bg: self.success.with_alpha(0.15),
                border: self.success.with_alpha(0.40),
            },
            Tone::Muted => ToneColors {
                fg: self.text_secondary,
                bg: self.bg_subtle,
                border: self.border_subtle,
            },
        }
    }
}

pub fn card_tone(status: CardStatus, attention: AttentionLevel) -> Tone {
    match (status, attention) {
        (CardStatus::Failed, _) | (_, AttentionLevel::WakeUp) => Tone::Danger,
        (CardStatus::Succeeded, _) => Tone::Success,
        (CardStatus::Degraded, _) => Tone::Warning,
        _ => Tone::Brand,
    }
}

pub fn phase_tone(state: PhaseState) -> Tone {
    match state {
        PhaseState::Done => Tone::Success,
        PhaseState::Active => Tone::Brand,
        PhaseState::Failed => Tone::Danger,
        PhaseState::Warning => Tone::Warning,
        PhaseState::Pending | PhaseState::Skipped => Tone::Muted,
    }
}

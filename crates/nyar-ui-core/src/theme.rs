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

/// Unified nyar design tokens (aligned with the nyar Brand Guide), consumed by all native apps.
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

    // Semantic & brand accents
    pub brand: Rgba,
    pub brand_primary: Rgba,
    pub brand_active: Rgba,
    pub brand_text: Rgba,
    pub live: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    pub success: Rgba,

    // Geometry
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
}

impl ThemeTokens {
    pub const fn for_dark(is_dark: bool) -> Self {
        if is_dark { Self::dark() } else { Self::light() }
    }

    pub const fn dark() -> Self {
        Self {
            bg_canvas: Rgba::hex(0x181D27),
            bg_sidebar: Rgba::hex(0x131720),
            bg_surface: Rgba::hex(0x1E2532),
            bg_elevated: Rgba::hex(0x232B3A),
            bg_subtle: Rgba::rgba(1.0, 1.0, 1.0, 0.05),
            bg_active: Rgba::hex(0x8074FF).with_alpha(0.15),

            border_subtle: Rgba::rgba(1.0, 1.0, 1.0, 0.09),
            border_strong: Rgba::rgba(1.0, 1.0, 1.0, 0.16),

            text_primary: Rgba::hex(0xF0F2FA),
            text_secondary: Rgba::hex(0xB6BECE),
            text_muted: Rgba::hex(0x96A3B8),

            brand: Rgba::hex(0x7C6AF7),
            brand_primary: Rgba::hex(0x705BDC),
            brand_active: Rgba::hex(0x9588FF),
            brand_text: Rgba::hex(0xB6ACFF),
            live: Rgba::hex(0x5CE1CB),
            danger: Rgba::hex(0xFF8B99),
            warning: Rgba::hex(0xEDBC73),
            success: Rgba::hex(0x5CE1CB),

            radius_sm: 6.0,
            radius_md: 8.0,
            radius_lg: 10.0,
        }
    }

    pub const fn light() -> Self {
        Self {
            bg_canvas: Rgba::hex(0xFFFFFF),
            bg_sidebar: Rgba::hex(0xF5F6FB),
            bg_surface: Rgba::hex(0xF6F8FC),
            bg_elevated: Rgba::hex(0xFFFFFF),
            bg_subtle: Rgba::hex(0x182451).with_alpha(0.05),
            bg_active: Rgba::hex(0x7058EA).with_alpha(0.08),

            border_subtle: Rgba::hex(0x182451).with_alpha(0.09),
            border_strong: Rgba::hex(0x1D2646).with_alpha(0.21),

            text_primary: Rgba::hex(0x1B2034),
            text_secondary: Rgba::hex(0x454E66),
            text_muted: Rgba::hex(0x5B6882),

            brand: Rgba::hex(0x7C6AF7),
            brand_primary: Rgba::hex(0x705BDC),
            brand_active: Rgba::hex(0x725AE1),
            brand_text: Rgba::hex(0x5845C5),
            live: Rgba::hex(0x097667),
            danger: Rgba::hex(0xB12A43),
            warning: Rgba::hex(0x925000),
            success: Rgba::hex(0x097667),

            radius_sm: 6.0,
            radius_md: 8.0,
            radius_lg: 10.0,
        }
    }

    pub const fn tone(&self, tone: Tone) -> ToneColors {
        match tone {
            Tone::Brand => ToneColors {
                fg: self.brand_text,
                bg: self.bg_active,
                border: self.brand_active.with_alpha(0.40),
            },
            Tone::Danger => ToneColors {
                fg: self.danger,
                bg: self.danger.with_alpha(0.15),
                border: self.danger.with_alpha(0.42),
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

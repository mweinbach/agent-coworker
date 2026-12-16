//! A decorative Rune shader overlay. The rounded-rectangle distance field replaces
//! the web component's masks and blur layers; the child keeps its layout and input.

use std::sync::LazyLock;

use rune::{El, ElementShader, ShaderSpec, el};

use crate::theme::ThemeTokens;

// Values correspond to the mode constants in beam.wgsl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeamStyle {
    Small = 0,
    Medium = 1,
    Line = 2,
    PulseInner = 3,
    PulseOutside = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeamLook {
    Glow,
    Dither,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeamPalette {
    Colorful,
    Mono,
    Ocean,
    Sunset,
    Forest,
    Candy,
    Ice,
    Gold,
}

impl BeamPalette {
    pub const ALL: [Self; 8] = [
        Self::Colorful,
        Self::Mono,
        Self::Ocean,
        Self::Sunset,
        Self::Forest,
        Self::Candy,
        Self::Ice,
        Self::Gold,
    ];

    // Clockwise around the perimeter, starting at the top left. Sampled
    // from the border gradients in border-beam/src/styles.ts.
    fn stops(self) -> [u32; 8] {
        match self {
            Self::Colorful => [
                0x288cff, 0xff3264, 0xff7828, 0xf032b4, 0xb428f0, 0x6446ff, 0x288cff, 0x32c850,
            ],
            Self::Mono => [
                0x8c8c8c, 0xb4b4b4, 0xbebebe, 0x919191, 0xa5a5a5, 0xaaaaaa, 0x969696, 0xa0a0a0,
            ],
            Self::Ocean => [
                0x3c78ff, 0x6450dc, 0x8c64f0, 0x5a6ee6, 0x8246ff, 0x7850ff, 0x4682ff, 0x5064c8,
            ],
            Self::Sunset => [
                0xffa028, 0xff5032, 0xff3c3c, 0xff8c32, 0xff5a46, 0xff6450, 0xffb43c, 0xff783c,
            ],
            Self::Forest => [
                0x1ebe78, 0x2ea05a, 0x78d246, 0x239164, 0x3cc38c, 0x5ac850, 0x28aa6e, 0x46b446,
            ],
            Self::Candy => [
                0xff5a8c, 0xf046aa, 0xe678dc, 0xf555a5, 0xd246e6, 0xc850f0, 0xfa3c96, 0xd73cc8,
            ],
            Self::Ice => [
                0x3cafe6, 0x5ac8f0, 0x96e6fa, 0x55c3eb, 0x41b4f5, 0x6ed2ff, 0x32a5dc, 0x82dcfa,
            ],
            Self::Gold => [
                0xffd25a, 0xf0be3c, 0xf5cd55, 0xd79b23, 0xffd764, 0xffe178, 0xe6af32, 0xe1a528,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BorderBeam {
    pub style: BeamStyle,
    pub look: BeamLook,
    pub palette: BeamPalette,
    pub radius: f32,
    pub strength: f32,
    pub duration_secs: f32,
}

impl BorderBeam {
    pub fn new(style: BeamStyle) -> Self {
        Self {
            style,
            look: BeamLook::Glow,
            palette: BeamPalette::Colorful,
            radius: if style == BeamStyle::Small {
                32.0
            } else {
                16.0
            },
            strength: 1.0,
            duration_secs: match style {
                BeamStyle::Small | BeamStyle::Medium => 1.96,
                BeamStyle::Line => 3.1,
                BeamStyle::PulseInner | BeamStyle::PulseOutside => 2.3,
            },
        }
    }

    /// Attach to a container with the same corner radius. Leave overflow visible
    /// for PulseOutside. No animation clock is requested in reduced motion.
    pub fn apply(self, content: El, theme: &ThemeTokens, reduced_motion: bool) -> El {
        static SPEC: LazyLock<ShaderSpec> =
            LazyLock::new(|| ShaderSpec::new(include_str!("beam.wgsl")));
        if self.strength <= 0.0 {
            return content;
        }
        let pad = if self.style == BeamStyle::PulseOutside {
            26.0
        } else {
            0.0
        };
        let mut shader = ElementShader::new(&*SPEC)
            .clock(!reduced_motion)
            .uniform_vec4([
                self.style as u8 as f32,
                f32::from(self.look == BeamLook::Dither),
                f32::from(theme.dark),
                pad,
            ])
            .uniform_vec4([
                self.radius.max(0.0),
                self.strength.min(1.0),
                self.duration_secs.max(0.1),
                f32::from(self.palette == BeamPalette::Mono),
            ]);
        for rgb in self.palette.stops() {
            let [_, r, g, b] = rgb.to_be_bytes();
            shader = shader.uniform_vec4([r, g, b, 0].map(|v| f32::from(v) / 255.0));
        }
        let edge = Some(-pad);
        content.child(
            el().pin(edge, edge, edge, edge)
                .a11y_hidden()
                .hover_passes_below()
                .shader(shader),
        )
    }
}

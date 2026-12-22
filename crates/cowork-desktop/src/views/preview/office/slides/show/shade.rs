//! The transitions that bend or break the whole picture. The graphics chip draws them, from the
//! old slide as it is on screen and finished pictures of the new one.

use std::sync::OnceLock;

use cowork_office::slides::{Shade, ShadeKind, Transition, TransitionKind};
use rune::{El, ElementShader, Pixels, ShaderPending, ShaderSpec, Tx};

use super::scene::Shaded;

macro_rules! source {
    ($file:literal) => {
        concat!(
            include_str!("shaders/common.wgsl"),
            include_str!(concat!("shaders/", $file, ".wgsl"))
        )
    };
}

fn source(kind: ShadeKind) -> &'static str {
    match kind {
        ShadeKind::Airplane => source!("airplane"),
        ShadeKind::Comb => source!("comb"),
        ShadeKind::Conveyor => source!("conveyor"),
        ShadeKind::Crush => source!("crush"),
        ShadeKind::Cube | ShadeKind::Rotate => source!("cube"),
        ShadeKind::Curtains => source!("curtains"),
        ShadeKind::Doors | ShadeKind::Window => source!("doors"),
        ShadeKind::Drape => source!("drape"),
        ShadeKind::FallOver => source!("fall"),
        ShadeKind::Ferris => source!("ferris"),
        ShadeKind::Flash => source!("flash"),
        ShadeKind::Flip => source!("flip"),
        ShadeKind::FlyThrough => source!("fly_through"),
        ShadeKind::Fracture => source!("fracture"),
        ShadeKind::Gallery => source!("gallery"),
        ShadeKind::Glitter => source!("glitter"),
        ShadeKind::Honeycomb => source!("honeycomb"),
        ShadeKind::Newsflash => source!("newsflash"),
        ShadeKind::Origami => source!("origami"),
        ShadeKind::PageCurl | ShadeKind::PeelOff => source!("curl"),
        ShadeKind::Pan => source!("pan"),
        ShadeKind::Prestige => source!("prestige"),
        ShadeKind::Ripple => source!("ripple"),
        ShadeKind::Shred => source!("shred"),
        ShadeKind::Switch => source!("switch"),
        ShadeKind::Vortex => source!("vortex"),
        ShadeKind::Warp => source!("warp"),
        ShadeKind::Wind => source!("wind"),
    }
}

/// The program for a transition. Each is built once, since a frame should not have to.
pub(super) fn program(kind: ShadeKind) -> ShaderSpec {
    static BUILT: [OnceLock<ShaderSpec>; 32] = [const { OnceLock::new() }; 32];
    let built = BUILT.get(kind as usize);
    let new = || ShaderSpec::new(source(kind));
    built.map_or_else(new, |own| own.get_or_init(new).clone())
}

/// Gets the program of a slide's transition ready before it is needed.
pub(in super::super) fn warm(transition: Option<&Transition>, tx: &mut Tx) {
    if let Some(TransitionKind::Shade(own)) = transition.and_then(|t| t.kind) {
        tx.prewarm_shader(program(own.kind));
    }
}

/// Turns `old`, which shows the slide that leaves, into a moment of the transition.
pub(super) fn draw(old: El, own: Shade, pictures: &Shaded, share: f32) -> El {
    let form = match own.kind {
        // The third way to turn a page.
        ShadeKind::PeelOff => 2,
        _ => own.form,
    };
    let numbers = [
        share,
        own.way.0.into(),
        own.way.1.into(),
        form.into(),
        f32::from(u8::from(own.kind.moves_content())),
    ];
    let mut shader = ElementShader::new(program(own.kind)).pending(ShaderPending::Hidden);
    for number in numbers {
        shader = shader.uniform_f32(number);
    }
    let Shaded { new, grounds, .. } = pictures;
    let pictures: Vec<&Pixels> = std::iter::once(new)
        .chain(grounds.iter().flatten())
        .collect();
    for picture in pictures {
        shader = shader.texture(picture);
    }
    old.shader(shader)
}

#[cfg(test)]
mod tests {
    use cowork_office::slides::transitions;
    use rune::ELEMENT_SHADER_PRELUDE_WGSL;
    use rune_wgsl::{HlslOptions, MslOptions, SpvOptions};

    use super::*;

    /// A shader that does not compile would leave only a fade, and only on that system.
    #[test]
    fn every_program_compiles_for_each_system() {
        let mut count = 0;
        for info in transitions() {
            let Some(TransitionKind::Shade(own)) = info.kinds().first().copied() else {
                continue;
            };
            let full = format!(
                "{ELEMENT_SHADER_PRELUDE_WGSL}\n{}",
                program(own.kind).source()
            );
            let name = info.name;
            rune_wgsl::compile_to_msl(&full, &MslOptions::default())
                .unwrap_or_else(|e| panic!("{name} on macOS: {e}"));
            rune_wgsl::compile_to_hlsl(&full, &HlslOptions::default())
                .unwrap_or_else(|e| panic!("{name} on Windows: {e}"));
            rune_wgsl::compile_to_spv(&full, &SpvOptions::default())
                .unwrap_or_else(|e| panic!("{name} on Linux: {e}"));
            count += 1;
        }
        assert!(count > 30, "{count}");
    }
}

//! Generated visualizations run as pure JavaScript event handlers in fresh QuickJS
//! contexts. The host supplies JSON only. No module loader, DOM or Cowork bindings.
//! Invoke on a worker thread, never inside a Rune layout or drawing callback.
pub mod svg;

use std::time::{Duration, Instant};

use resvg::tiny_skia::Pixmap;
use rquickjs::{Context, Function, Runtime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_HTML_BYTES: usize = 64 * 1024;
pub const MAX_SCRIPT_BYTES: usize = 32 * 1024;
const MAX_STATE_BYTES: usize = 16 * 1024;
const TIME_LIMIT: Duration = Duration::from_millis(100);
pub const WIDTH: u32 = 720;
pub const HEIGHT: u32 = 360;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    pub title: String,
    pub javascript: String,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Init,
    Move { x: f32, y: f32 },
    Leave,
    Click { x: f32, y: f32 },
    Key { key: &'static str },
    Tick { dt: f64 },
}

pub struct Frame {
    pub state: Value,
    pub caption: String,
    pub animate: bool,
    pixmap: Pixmap,
}

impl Frame {
    pub fn png(&self) -> Result<Vec<u8>, String> {
        svg::encode(&self.pixmap)
    }

    /// Rune takes straight-alpha sRGB pixels. SVG output is premultiplied.
    pub fn into_rgba(self) -> (u32, u32, Vec<u8>) {
        let (w, h) = (self.pixmap.width(), self.pixmap.height());
        let mut pixels = self.pixmap.take();
        for px in pixels.as_chunks_mut::<4>().0 {
            let a = u16::from(px[3]);
            if a != 0 && a != 255 {
                for c in &mut px[..3] {
                    *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        (w, h, pixels)
    }
}

#[derive(Deserialize)]
struct Output {
    svg: String,
    state: Value,
    #[serde(default)]
    caption: String,
    #[serde(default)]
    animate: bool,
}

impl Script {
    pub fn path(id: &str) -> Option<String> {
        cowork_protocol::visualization_path(id).map(|_| format!("visualizations/{id}.json"))
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.title.len() > 256 || self.title.contains(char::is_control) {
            return Err("Use a single-line title up to 256 bytes".into());
        }
        if self.javascript.trim().is_empty() || self.javascript.len() > MAX_SCRIPT_BYTES {
            return Err("Supply a nonempty JavaScript function body up to 32 KiB".into());
        }
        Ok(())
    }

    pub fn frame(&self, state: &Value, event: Event, dark: bool) -> Result<Frame, String> {
        self.validate()?;
        let input = json!({"width":WIDTH,"height":HEIGHT,"dark":dark,"state":state,"event":event});
        let out = self.evaluate(input)?;
        if !out.state.is_object() || out.state.to_string().len() > MAX_STATE_BYTES {
            return Err("Keep state as a JSON object within 16 KiB".into());
        }
        if out.caption.len() > 512 || out.caption.contains(char::is_control) {
            return Err("Use a single-line caption up to 512 bytes".into());
        }
        if out.svg.trim().is_empty() {
            return Err("Return SVG elements inside the frame".into());
        }
        // Fix the viewport in the host. Pointer coordinates and raster size always agree.
        let markup = format!(
            r#"<svg width="1080" height="540" viewBox="0 0 {WIDTH} {HEIGHT}">{}</svg>"#,
            out.svg
        );
        let pixmap = svg::rasterize(&markup)?;
        Ok(Frame {
            state: out.state,
            caption: out.caption,
            animate: out.animate,
            pixmap,
        })
    }

    fn evaluate(&self, input: Value) -> Result<Output, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_memory_limit(12 * 1024 * 1024);
        runtime.set_max_stack_size(512 * 1024);
        let deadline = Instant::now() + TIME_LIMIT;
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        let source = format!(
            r#"(function (input) {{
            "use strict";
            const {{width,height,dark,state,event}} = input;
            const result = (function() {{
                {}
            }})();
            if (typeof result === "string") return {{svg:result, state}};
            if (!result || typeof result.svg !== "string") throw new Error("Return an SVG fragment or an object with svg, caption and optional animate");
            return {{svg:result.svg, state, caption:result.caption, animate:result.animate}};
        }})"#,
            self.javascript
        );
        let encoded = context.with(|ctx| {
            let run = || -> rquickjs::Result<String> {
                let draw: Function = ctx.eval(source)?;
                let args = ctx.json_parse(input.to_string())?;
                let result: rquickjs::Value = draw.call((args,))?;
                ctx.json_stringify(result)?
                    .ok_or(rquickjs::Error::Unknown)?
                    .to_string()
            };
            run().map_err(|err| {
                if Instant::now() >= deadline {
                    return "Visualization exceeded its 100 ms JavaScript time limit".into();
                }
                let message = ctx
                    .catch()
                    .as_exception()
                    .and_then(|e| e.message())
                    .unwrap_or_else(|| err.to_string());
                format!(
                    "Visualization JavaScript failed: {}",
                    message.chars().take(256).collect::<String>()
                )
            })
        })?;
        if encoded.len() > 128 * 1024 {
            return Err("Visualization output exceeds 128 KiB".into());
        }
        serde_json::from_str(&encoded).map_err(|err| format!("Invalid visualization result: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(body: &str) -> Result<Frame, String> {
        Script {
            title: "Sample".into(),
            javascript: body.into(),
        }
        .frame(&json!({}), Event::Init, false)
    }

    #[test]
    fn state_is_explicit_and_inputs_are_json_only() {
        let chart=Script{title:"Counter".into(),javascript:r#"
            if ([typeof document, typeof fetch, typeof process, typeof require, typeof tools, typeof WebSocket].some(x=>x!=='undefined')) throw Error('ambient capability');
            state.n = (state.n || 0) + (event.type==='click' ? 1:0);
            return {svg:'<circle cx="100" cy="100" r="12" fill="teal"/>',caption:String(state.n),animate:dark};
        "#.into()};
        let init = chart.frame(&json!({}), Event::Init, false).unwrap();
        assert_eq!(init.caption, "0");
        assert!(init.png().unwrap().starts_with(b"\x89PNG"));
        let next = chart
            .frame(&init.state, Event::Click { x: 100., y: 100. }, true)
            .unwrap();
        assert_eq!(next.caption, "1");
        assert!(next.animate);
        assert_eq!(next.state, json!({"n":1}));
    }

    #[test]
    fn bad_scripts_and_unbounded_results_are_recoverable() {
        for body in [
            "while(true){}",
            "throw Error('broken')",
            "return '<script/>'",
            "return '<rect onload=\"alert(1)\"/>'",
            "state.s='z'.repeat(20000); return '<g/>'",
            "return 'a'.repeat(200000)",
            "return 12",
            "return 'z'.repeat(32000000)",
        ] {
            assert!(run(body).is_err(), "{body}");
        }
        assert!(run("return '<rect width=\"2\" height=\"2\"/>';").is_ok());
    }
}

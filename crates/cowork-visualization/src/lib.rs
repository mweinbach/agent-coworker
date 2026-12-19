//! Sandboxed GenUI JSX/TSX compiler, QuickJS runtime, and sanitized SVG renderer shared by
//! Cowork backend and desktop crates.
//!
//! Invoke compilation, evaluation, and SVG rasterization on a worker thread, never inside a Rune
//! layout or drawing callback.

pub mod compiler;
pub mod runtime;
pub mod svg;

pub use compiler::{compile, repair_streaming_source};
pub use cowork_protocol::genui::{
    CompiledUiProgram, UiEvalResult, UiEvent, UiNode, UiStateSnapshot, UiTheme,
};
pub use runtime::{
    EvaluatedUi, RenderedSvg, evaluate, evaluate_with_svg_cache, has_visible_content,
    svg_markup_hash,
};

/// Maximum UTF-8 byte length accepted by the SVG sanitizer.
pub const MAX_HTML_BYTES: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn collect_text(node: &UiNode, out: &mut Vec<String>) {
        match node {
            UiNode::Text { text } => out.push(text.clone()),
            UiNode::Element {
                children, props, ..
            } => {
                if let Some(v) = props.get("value").and_then(|v| v.as_str()) {
                    out.push(format!("val:{v}"));
                }
                if let Some(v) = props.get("label").and_then(|v| v.as_str()) {
                    out.push(format!("lbl:{v}"));
                }
                for c in children {
                    collect_text(c, out);
                }
            }
            UiNode::Fragment { children } => {
                for c in children {
                    collect_text(c, out);
                }
            }
        }
    }

    fn find_handlers(node: &UiNode, tag_match: &str, event: &str, out: &mut Vec<String>) {
        match node {
            UiNode::Element {
                tag,
                handlers,
                children,
                ..
            } => {
                if cowork_protocol::genui::canonical_tag(tag) == tag_match
                    && let Some(id) = handlers.get(event)
                {
                    out.push(id.clone());
                }
                for c in children {
                    find_handlers(c, tag_match, event, out);
                }
            }
            UiNode::Fragment { children } => {
                for c in children {
                    find_handlers(c, tag_match, event, out);
                }
            }
            UiNode::Text { .. } => {}
        }
    }

    fn joined_text(node: &UiNode) -> String {
        let mut parts = Vec::new();
        collect_text(node, &mut parts);
        parts.join(" ")
    }

    #[test]
    fn bake_sale_without_semicolons_renders_and_updates_on_click() {
        let src = r#"
const [n, setN] = useState(10)
<Card title="Bake sale">
  <Row justify="between" align="center">
    <Stat label="Raised" value={`$${n * 2}`} />
    <Button variant="primary" onClick={() => setN(n + 1)}>Sell a cookie</Button>
  </Row>
</Card>
"#;
        let program = compile(src, true).expect("compile bake sale");
        let theme = UiTheme::light_default();
        let first = evaluate(&program, &UiStateSnapshot::new(), &theme, 720.0, None).unwrap();
        assert!(
            joined_text(&first.tree).contains("val:$20"),
            "{}",
            joined_text(&first.tree)
        );
        let mut clicks = Vec::new();
        find_handlers(&first.tree, "Button", "onClick", &mut clicks);
        assert_eq!(clicks.len(), 1);
        let next = evaluate(
            &program,
            &first.state,
            &theme,
            720.0,
            Some(&UiEvent {
                handler: clicks[0].clone(),
                payload: json!(null),
            }),
        )
        .unwrap();
        assert!(
            joined_text(&next.tree).contains("val:$22"),
            "{}",
            joined_text(&next.tree)
        );
    }

    #[test]
    fn streaming_interleaved_checklist_preserves_user_toggle_across_deltas() {
        let theme = UiTheme::light_default();
        let part1 = r#"const [a, setA] = useState(false)
<Checkbox checked={a} onChange={setA} label="QA pass" />
"#;
        let p1 = compile(part1, false).expect("compile part 1");
        let r1 = evaluate(&p1, &UiStateSnapshot::new(), &theme, 720.0, None).unwrap();
        assert!(joined_text(&r1.tree).contains("lbl:QA pass"));
        let mut toggles = Vec::new();
        find_handlers(&r1.tree, "Checkbox", "onChange", &mut toggles);
        assert_eq!(toggles.len(), 1);
        let toggled = evaluate(
            &p1,
            &r1.state,
            &theme,
            720.0,
            Some(&UiEvent {
                handler: toggles[0].clone(),
                payload: json!(true),
            }),
        )
        .unwrap();

        // Mid-stream: second checkbox tag is half-written.
        let part2 = r#"const [a, setA] = useState(false)
<Checkbox checked={a} onChange={setA} label="QA pass" />
const [b, setB] = useState(false)
<Checkbox checked={b} onCha"#;
        let p2 = compile(part2, false).expect("compile mid-stream part 2");
        let r2 = evaluate(&p2, &toggled.state, &theme, 720.0, None).unwrap();
        assert!(joined_text(&r2.tree).contains("lbl:QA pass"));

        // Final settled program: first checkbox MUST still be true!
        let full = r#"const [a, setA] = useState(false)
<Checkbox checked={a} onChange={setA} label="QA pass" />
const [b, setB] = useState(false)
<Checkbox checked={b} onChange={setB} label="Draft notes" />
<Text>{(a ? 1 : 0) + (b ? 1 : 0)}/2 done</Text>"#;
        let p_full = compile(full, true).expect("compile full checklist");
        let r_full = evaluate(&p_full, &r2.state, &theme, 720.0, None).unwrap();
        let txt = joined_text(&r_full.tree);
        assert!(
            txt.contains("lbl:QA pass") && txt.contains("lbl:Draft notes"),
            "{txt}"
        );
        assert!(
            txt.contains("1 /2 done") || txt.contains("1/2 done"),
            "{txt}"
        );
    }

    #[test]
    fn streaming_auto_closes_unclosed_tags_apostrophes_and_default_export() {
        let theme = UiTheme::light_default();
        for partial in [
            r#"<Card title="Note"><Stack><Text>Don't forget"#,
            r#"<Card title="Note"><Text>Hello</Text><Button onClick={() => setN("#,
            r#"<Card title="Note"><Text>Value: {1 + "#,
            r#"<Card title="Note"><Text>Hi</Te"#,
            "export default function App() {\n  const [n, setN] = useState<number>(7)\n  return (\n    <Card title=\"Bagels\">\n      <Stat label=\"Flour\" value={`${n * 75} g`} />\n      <Stepper val",
        ] {
            let program =
                compile(partial, false).unwrap_or_else(|e| panic!("failed {partial:?}: {e}"));
            let res = evaluate(&program, &UiStateSnapshot::new(), &theme, 720.0, None)
                .unwrap_or_else(|e| panic!("eval failed {partial:?}: {e}"));
            assert!(has_visible_content(&res.tree), "empty for {partial:?}");
        }
    }

    #[test]
    fn inline_svg_jsx_serializes_and_rasterizes_with_theme_and_caches() {
        let src = r#"
const [x, setX] = useState(40)
<Stack>
  <svg viewBox="0 0 200 80" width={200} height={80} alt="Dot">
    <line x1="10" y1="40" x2="190" y2="40" stroke={theme.border} strokeWidth={2} />
    <circle cx={x} cy={40} r={12} fill={theme.accent} />
  </svg>
  <Slider value={x} min={20} max={180} onChange={setX} />
</Stack>
"#;
        let program = compile(src, true).expect("compile svg");
        let light = UiTheme::light_default();
        let mut cache = std::collections::HashMap::new();
        let r1 = evaluate_with_svg_cache(
            &program,
            &UiStateSnapshot::new(),
            &light,
            720.0,
            None,
            &mut cache,
        )
        .unwrap();
        assert_eq!(r1.svgs.len(), 1);
        let bmp = r1
            .svgs
            .values()
            .next()
            .unwrap()
            .as_ref()
            .expect("rasterized svg");
        // 200x80 oversampled 2x -> 400x160
        assert_eq!((bmp.width, bmp.height), (400, 160));
        assert_eq!(bmp.rgba.len(), 400 * 160 * 4);
        assert_eq!(cache.len(), 1);

        // Moving the slider updates state and rasterizes a new SVG.
        let mut sliders = Vec::new();
        find_handlers(&r1.tree, "Slider", "onChange", &mut sliders);
        let r2 = evaluate_with_svg_cache(
            &program,
            &r1.state,
            &light,
            720.0,
            Some(&UiEvent {
                handler: sliders[0].clone(),
                payload: json!(120),
            }),
            &mut cache,
        )
        .unwrap();
        assert_eq!(cache.len(), 2);

        // Switching to dark mode preserves slider state (120) and re-renders with dark theme.
        let dark = UiTheme::dark_default();
        let r3 =
            evaluate_with_svg_cache(&program, &r2.state, &dark, 720.0, None, &mut cache).unwrap();
        assert!(r3.state.values().any(|v| v == &json!(120)));
        assert_eq!(cache.len(), 3);
    }

    #[test]
    fn tabs_and_disclosure_work_uncontrolled_and_comparisons_are_preserved() {
        let src = r#"
const ok = 1 < 2 && 3 > 1
<Stack>
  <Text>{ok ? "yes" : "no"}</Text>
  <Tabs defaultValue="b">
    <Tab value="a" label="First"><Text>Alpha</Text></Tab>
    <Tab value="b" label="Second"><Text>Beta</Text></Tab>
  </Tabs>
  <Disclosure title="More"><Text>Hidden details</Text></Disclosure>
</Stack>
"#;
        let program = compile(src, true).expect("compile tabs");
        let theme = UiTheme::light_default();
        let r1 = evaluate(&program, &UiStateSnapshot::new(), &theme, 720.0, None).unwrap();
        let t1 = joined_text(&r1.tree);
        assert!(
            t1.contains("yes") && t1.contains("Beta") && !t1.contains("Alpha"),
            "{t1}"
        );
        let mut seg = Vec::new();
        find_handlers(&r1.tree, "Segmented", "onChange", &mut seg);
        let r2 = evaluate(
            &program,
            &r1.state,
            &theme,
            720.0,
            Some(&UiEvent {
                handler: seg[0].clone(),
                payload: json!("a"),
            }),
        )
        .unwrap();
        assert!(joined_text(&r2.tree).contains("Alpha"));
    }

    #[test]
    fn sandbox_blocks_imports_eval_globals_prototype_pollution_and_bad_svg() {
        let theme = UiTheme::light_default();
        for bad_compile in [
            "import fs from 'fs'\n<Text>x</Text>",
            "export * from 'fs'",
            "const m = import('fs')\n<Text>x</Text>",
            "debugger\n<Text>x</Text>",
        ] {
            assert!(
                compile(bad_compile, true).is_err(),
                "expected compile err: {bad_compile}"
            );
        }

        let ambient = r#"
const leaked = [
  typeof fetch, typeof WebSocket, typeof XMLHttpRequest,
  typeof document, typeof window, typeof process,
  typeof require, typeof tools, typeof std, typeof os,
  typeof eval, typeof Function, typeof globalThis,
].filter(t => t !== "undefined")
<Text>{leaked.length === 0 ? "clean" : leaked.join(",")}</Text>
"#;
        let p = compile(ambient, true).unwrap();
        let r = evaluate(&p, &UiStateSnapshot::new(), &theme, 720.0, None).unwrap();
        assert_eq!(joined_text(&r.tree), "clean");

        for bad_run in [
            "while (true) {} <Text>x</Text>",
            "Object.prototype.polluted = 1; <Text>x</Text>",
            "const [s] = useState('z'.repeat(20000)); <Text>{s}</Text>",
            "const ctor = (() => {}).constructor; ctor('return 1')(); <Text>x</Text>",
            "const a = 'z'.repeat(32000000); <Text>{a.length}</Text>",
        ] {
            if let Ok(prog) = compile(bad_run, true) {
                assert!(
                    evaluate(&prog, &UiStateSnapshot::new(), &theme, 720.0, None).is_err(),
                    "expected runtime err: {bad_run}"
                );
            }
        }

        // Unsafe SVG fails locally inside `svgs` map without discarding the sibling heading.
        let bad_svg = r#"<Card><Heading>Still here</Heading><Svg markup="<svg width='10' height='10'><script>alert(1)</script></svg>" /></Card>"#;
        let p_svg = compile(bad_svg, true).unwrap();
        let r_svg = evaluate(&p_svg, &UiStateSnapshot::new(), &theme, 720.0, None).unwrap();
        assert!(joined_text(&r_svg.tree).contains("Still here"));
        assert!(r_svg.svgs.values().next().unwrap().is_err());
    }
}

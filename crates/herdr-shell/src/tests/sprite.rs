use crate::{AppAssets, ScriptView, ShellRoot, ShellRuntime};
use gpui::{point, px, size, AppContext as _, Context, DevicePixels, HeadlessAppContext, HeadlessAtlas, IntoElement, MonochromeSprite, NoopTextSystem, PlatformAtlas, PlatformHeadlessRenderer, Render, Scene, Size, SpriteAnimationId, Window, WindowHandle};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="8" height="16"/></svg>"#;
const PAIR: &str = r##"return div().relative().size_full().bg('#000000')
    .child(svg('icon.svg').absolute().left(0).top(0).size(16).text_color('#ff0000').spin(900))
    .child(svg('icon.svg').absolute().left(24).top(0).size(16).text_color('#00ff00')
      .loop('opacity', {from:0.25, to:1, period:900, easing:'linear'}));"##;
const SCENE_INSPECTED: &str = "scene inspected without rasterization";

// This backend inspects the actual readback scene; it deliberately cannot supply pixels.
struct SceneReader {
    atlas: Arc<HeadlessAtlas>,
    sprites: Rc<RefCell<Vec<MonochromeSprite>>>,
}

impl PlatformHeadlessRenderer for SceneReader {
    fn render_scene_to_image(&mut self, scene: &Scene, _: Size<DevicePixels>) -> anyhow::Result<image::RgbaImage> {
        self.sprites.borrow_mut().clone_from(&scene.monochrome_sprites);
        anyhow::bail!(SCENE_INSPECTED)
    }

    fn render_scene(&mut self, scene: &Scene, _: Size<DevicePixels>) -> anyhow::Result<()> {
        self.sprites.borrow_mut().clone_from(&scene.monochrome_sprites);
        Ok(())
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> { self.atlas.clone() }
}

struct Fixture {
    cx: HeadlessAppContext,
    root: WindowHandle<ShellRoot>,
    runtime: Rc<ShellRuntime>,
    sprites: Rc<RefCell<Vec<MonochromeSprite>>>,
    _assets: tempfile::TempDir,
}

impl Fixture {
    fn new(body: &str, cached: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("icon.svg"), ICON).unwrap();
        let sprites = Rc::new(RefCell::new(Vec::new()));
        let observed = sprites.clone();
        let mut cx = HeadlessAppContext::with_platform(Arc::new(NoopTextSystem), Arc::new(AppAssets::new(dir.path().into())), move || {
            Ok(Some(Box::new(SceneReader { atlas: Arc::default(), sprites: observed.clone() })))
        });
        let runtime = ShellRuntime::new_isolated().unwrap();
        cx.update(|cx| { crate::init(cx); runtime.set_global(cx); });
        let source = format!("import {{View, svg, div}} from 'gpui-kit'; export default class extends View {{ render(cx) {{ {body} }} }}");
        let ty = runtime.load_source("sprite.js", &source).unwrap();
        let root = cx.open_window(size(px(80.), px(56.)), |window, cx| {
            let view = runtime.instantiate_view(&ty, window, cx).unwrap();
            cx.new(|cx| {
                let mut root = ShellRoot::new(view.into(), window, cx);
                root.set_fit_content(!cached, cx);
                root
            })
        }).unwrap();
        Self { cx, root, runtime, sprites, _assets: dir }
    }

    fn assert_inspected(result: anyhow::Result<image::RgbaImage>) {
        assert_eq!(result.unwrap_err().to_string(), SCENE_INSPECTED);
    }

    fn sprites(&mut self) -> Vec<MonochromeSprite> {
        Self::assert_inspected(self.cx.capture_screenshot(self.root.into()));
        self.sprites.borrow().clone()
    }

    fn draws(&mut self) -> u64 {
        self.cx.update_window(self.root.into(), |_, window, _| window.frame_duration_snapshot().draw_duration_histogram.len()).unwrap()
    }

    fn tick(&mut self, ms: u64) {
        self.cx.advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }
}

#[test]
fn sprite_spin_and_opacity_survive_replay_without_drawing() {
    for cached in [false, true] {
        let mut f = Fixture::new(PAIR, cached);
        let registered = |f: &mut Fixture| {
            let sprites = f.sprites();
            assert_eq!(sprites.len(), 2);
            assert!(sprites.iter().all(|s| s.animation != SpriteAnimationId::NONE), "both SVGs must register scene animations");
        };
        registered(&mut f);
        let before = f.runtime.metrics().read();
        f.cx.update_window(f.root.into(), |root, _, cx| cx.notify(root.entity_id())).unwrap();
        registered(&mut f);
        if cached { assert_eq!(f.runtime.metrics().read().materializations(), before.materializations(), "replay, not rematerialization"); }
        let before = f.runtime.metrics().read();
        let draws = f.draws();
        for _ in 0..4 { f.tick(225); }
        assert!(draws > 0);
        assert_eq!(f.draws(), draws, "no whole-window draws to animate");
        assert_eq!(f.runtime.metrics().read().materializations(), before.materializations(), "no ScriptView renders");
        assert_eq!(f.runtime.metrics().read().script_renders(), before.script_renders());
    }
}

#[test]
fn sprite_opacity_respects_clip_hover_theme_and_reduced_motion() {
    let mut f = Fixture::new(r##"return div().size_full().child(div().id('trigger').w(10).h(16).overflow_hidden()
      .hover(s => s.opacity(0.5)).tooltip('Working').child(svg('icon.svg').size(16).flex_none()
      .text_color(cx.theme().appearance === 'dark' ? '#00ff00' : '#ff0000')
      .loop('opacity', {from:0.25, to:1, period:900})));"##, true);
    f.cx.update_window(f.root.into(), |_, w, cx| w.simulate_mouse_move(point(px(40.), px(30.)), cx)).unwrap();
    let sprite = f.sprites()[0];
    assert_ne!(sprite.animation, SpriteAnimationId::NONE);
    assert!(sprite.content_mask.bounds.size.width < sprite.bounds.size.width);
    f.cx.update_window(f.root.into(), |_, w, cx| {
        cx.set_reduce_motion(true);
        gpui_base::Theme::global_mut(cx).appearance = gpui_base::ThemeAppearance::Dark;
        w.refresh();
    }).unwrap();
    let sprite = f.sprites()[0];
    assert_eq!(sprite.animation, SpriteAnimationId::NONE);
    let ink = gpui::Hsla::from(gpui::rgb(0x00ff00));
    assert_eq!(sprite.color, ink.opacity(0.25));
    f.cx.update_window(f.root.into(), |_, w, cx| w.simulate_mouse_move(point(px(4.), px(4.)), cx)).unwrap();
    assert_eq!(f.sprites()[0].color, ink.opacity(0.125), "trigger hover modulates the static pulse");
    f.cx.simulate_window_scale_factor_change(f.root.into(), 1.0);
    let s = f.sprites()[0];
    assert_eq!(s.content_mask.bounds.size.width.0, 10.);
    f.cx.update_window(f.root.into(), |_, _, cx| cx.set_reduce_motion(false)).unwrap();
    assert_ne!(f.sprites()[0].animation, SpriteAnimationId::NONE);
}

#[test]
fn sprite_opacity_falls_back_when_more_than_the_mask_must_animate() {
    for (element, svg_count) in [
        ("svg('icon.svg').size(16).bg('#ffffff').loop('opacity', p)", 1),
        ("svg('icon.svg').size(16).loop('opacity', {...p, easing:'ease-in'})", 1),
        ("div().size(10).bg('#ff0000').loop('opacity', p)", 0),
    ] {
        let body = format!("const p = {{from:0.25, to:1, period:900}}; return div().size_full().child({element});");
        let mut f = Fixture::new(&body, true);
        let sprites = f.sprites();
        assert_eq!(sprites.len(), svg_count, "{element}");
        assert!(sprites.iter().all(|s| s.animation == SpriteAnimationId::NONE), "{element}");
        f.cx.run_until_parked();
        let before = f.draws();
        f.tick(40);
        assert!(f.draws() > before, "{element} must wake its view");
    }
}

#[test]
fn sprite_check_builds_only_the_initial_pose() {
    struct Checked(Rc<ShellRuntime>, crate::RenderSnapshot);
    impl Render for Checked {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            crate::materialize::try_materialize(&self.0, &self.1, w, cx).unwrap()
        }
    }
    let mut f = Fixture::new(PAIR, true);
    f.root.update(&mut f.cx, |root, w, cx| {
        let view = root.content().clone().downcast::<ScriptView>().unwrap();
        let snapshot = view.read(cx).snapshot().unwrap().clone();
        w.replace_root(cx, |_, _| Checked(f.runtime.clone(), snapshot));
    }).unwrap();
    let sprites = f.sprites();
    assert_eq!(sprites.len(), 2);
    assert!(sprites.iter().all(|s| s.animation == SpriteAnimationId::NONE));
    let pulse = sprites.iter().find(|s| s.color.h == gpui::green().h).unwrap();
    assert_eq!(pulse.color.a, 0.25);
    let draws = f.draws();
    f.tick(900);
    assert_eq!(f.draws(), draws);
}

#[test]
fn sprite_shot_samples_clean_and_rebuilt_scenes_at_the_same_phase() {
    let mut f = Fixture::new(PAIR, true);
    f.tick(225);
    for dirty in [false, true] {
        if dirty { f.cx.update_window(f.root.into(), |_, w, _| w.refresh()).unwrap(); }
        Fixture::assert_inspected(f.root.render_current_to_image(&mut f.cx));
        let sprites = f.sprites.borrow();
        let spin = sprites.iter().find(|s| s.color.h == gpui::red().h).unwrap();
        let pulse = sprites.iter().find(|s| s.color.h == gpui::green().h).unwrap();
        let m = spin.transformation.rotation_scale;
        assert!(m[0][0].abs() < 1e-5 && (m[1][0] - 1.).abs() < 1e-5, "quarter-turn at capture, dirty={dirty}: {m:?}");
        assert!((pulse.color.a - 0.625).abs() < 1e-5, "quarter-period alpha, dirty={dirty}: {}", pulse.color.a);
    }
}

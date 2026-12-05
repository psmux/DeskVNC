use bench_stage::{drag_target, render_rgba, Layout, Scene, StageState, View};

#[test]
fn stage_is_found_with_unrelated_teal_pixels_on_the_desktop() {
    let layout = Layout::fit(480, 300);
    let stage = render_rgba(layout, &StageState::default(), 17, 91);
    let (width, height) = (800, 600);
    let (left, top) = (100, 120);
    let mut desktop = vec![0; width * height * 4];
    for (x, y) in [(12, 10), (760, 550), (36, 556)] {
        let offset = (y * width + x) * 4;
        desktop[offset..offset + 3].copy_from_slice(&bench_stage::TEAL);
    }
    let stride = layout.width as usize * 4;
    for (row, pixels) in stage.chunks_exact(stride).enumerate() {
        let offset = ((top + row) * width + left) * 4;
        desktop[offset..offset + stride].copy_from_slice(pixels);
    }
    let view = View {
        rgba: &desktop,
        width: width as u32,
        height: height as u32,
    };
    let map = view.locate().expect("stage located by its border and code");
    assert_eq!((map.x0, map.y0), (left as f32, top as f32));
    assert_eq!(view.code(&map).unwrap().frame, 17);
}

#[test]
fn drag_markers_distinguish_a_partially_updated_panel() {
    let layout = Layout::fit(960, 600);
    let mut state = StageState::default();
    state.set_scene(Scene::Drag, 0);
    let old = drag_target(0, 37.5);
    let next = drag_target(1, 37.5);
    let frame = |state: &mut StageState, (x, y): (f32, f32)| {
        state.pointer = Some((x * layout.unit as f32, y * layout.unit as f32));
        render_rgba(layout, state, 1, 0)
    };
    let view = |rgba| View {
        rgba,
        width: layout.width,
        height: layout.height,
    };
    let pointer_only = frame(&mut state, old);
    let map = view(&pointer_only).locate().unwrap();
    assert!(view(&pointer_only).marked(&map, old.0, old.1));
    assert_eq!(view(&pointer_only).drag_corners(&map, old.0, old.1), 0);

    state.dragging = true;
    let mut old_frame = frame(&mut state, old);
    let next_frame = frame(&mut state, next);
    assert_eq!(view(&next_frame).code(&map).unwrap().scene, Scene::Drag);
    assert_eq!(view(&next_frame).drag_corners(&map, next.0, next.1), 4);
    assert_eq!(view(&next_frame).drag_corners(&map, old.0, old.1), 0);

    let (_, cut) = map.pixel(next.0, next.1 + 1.0);
    let end = (cut * layout.width * 4) as usize;
    old_frame[..end].copy_from_slice(&next_frame[..end]);
    assert!(view(&old_frame).marked(&map, next.0, next.1));
    assert_eq!(view(&old_frame).drag_corners(&map, next.0, next.1), 2);
}

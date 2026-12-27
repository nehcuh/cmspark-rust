use super::{Origin, Store, view::expert_review_sections};
use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};

#[test]
fn expert_review_sections_preserve_real_prompts_and_unescaped_templates() {
    let db = Store::memory();
    for id in ["expert-project-manager", "expert-qa"] {
        let pack = db.pack(id).unwrap();
        let role = db.reviewed_expert(id).unwrap();
        let sections = expert_review_sections(&pack);
        let prompt = pack["system_prompt_append"].as_str().unwrap();
        assert_eq!(sections[0].1, prompt);
        assert!(role["instructions"].as_str().unwrap().contains(prompt));
        let docs = pack["materials"].as_array().unwrap();
        assert!(!docs.is_empty());
        assert_eq!(sections.len(), docs.len() + 1);
        for (doc, (title, body)) in docs.iter().zip(&sections[1..]) {
            assert!(title.contains(doc["title"].as_str().unwrap()));
            assert_eq!(body, doc["body"].as_str().unwrap());
            assert!(body.contains('\n') && !body.contains("\\n"));
        }
    }
}

#[gpui_kit::test]
fn expert_review_toggle_keeps_trial_above_bounded_details(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1120.), px(1400.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let run = db.begin("项目安排", false).unwrap();
            db.delta(run.ticket, "周五交付");
            db.finish(run.ticket, Ok(())).unwrap();
            let origin = Origin::Conversation(db.public_id(db.selected).unwrap());
            s.add_material(origin, w, cx);
            s.delivery_editor.set_method("周报", "核对进度", w, cx);
        });
        w.render_frame(cx);
        w.click("team-open", cx);
        let packs = app.read(cx).local.as_ref().unwrap().packs().unwrap();
        let indices = ["expert-project-manager", "expert-qa"]
            .map(|tag| packs.iter().position(|p| p["id"] == tag).unwrap());
        for i in indices {
            w.render_frame(cx);
            w.click(("choose-team", i), cx);
        }
        w.render_frame(cx);
        let run = w.find("run-team");
        assert!(run.visible());
        let start = run.bounds();
        assert!(start.top() - w.find("team-open").bounds().bottom() < px(320.));
        assert!(w.try_find(("reviewer-content", 0usize)).is_none());
        for i in [0usize, 1] {
            w.click(("reviewer-detail", i), cx);
            w.render_frame(cx);
            let content = w.find(("reviewer-content", i)).bounds();
            assert!(content.top() >= w.find("run-team").bounds().bottom());
            assert!(content.size.height > px(0.) && content.size.height <= px(260.));
            assert!(w.try_find(("reviewer-content", 1usize - i)).is_none());
        }
        w.click(("choose-team", indices[0]), cx);
        w.render_frame(cx);
        assert!(app.read(cx).delivery_editor.reviewer_detail.is_none());
        assert!(w.find("run-team").disabled().unwrap_or(false));
    })
    .unwrap();
}

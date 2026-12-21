use jarvis_core::{compose, plan, validate, Op};

fn ops_names(ops: &[Op]) -> String {
    ops.iter()
        .map(|o| o.operation())
        .collect::<Vec<_>>()
        .join("|")
}

fn app_of(op: &Op) -> String {
    op.get_str("app")
        .or_else(|| op.get_str("target"))
        .or_else(|| op.get_str("args"))
        .unwrap_or_default()
}

fn text_of(op: &Op) -> String {
    op.get_str("text")
        .or_else(|| op.get_str("target"))
        .unwrap_or_default()
}

#[test]
fn open_then_type_composes_with_wait() {
    let ops = compose::plan_composed("open notepad and type hi im adrian").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|wait|type");
    assert!(app_of(&ops[0]).contains("notepad"));
    assert!(ops[1].get_f64("seconds", 0.0) >= 1.0);
    assert_eq!(text_of(&ops[2]), "hi im adrian");
    assert!(
        ops[2]
            .get_str("app")
            .map(|a| a.to_lowercase().contains("notepad"))
            .unwrap_or(false),
        "type should be bound to the launched app, got {:?}",
        ops[2].get_str("app")
    );
}

#[test]
fn open_then_search_composes() {
    let ops = compose::plan_composed("open chrome and search for jarvis").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|web_task");
    assert!(app_of(&ops[0]).contains("chrome"));
    assert!(ops[1]
        .get_str("goal")
        .unwrap_or_default()
        .contains("jarvis"));
}

#[test]
fn open_site_then_search_collapses_to_site_search() {
    let ops = compose::plan_composed("open youtube and search for lofi beats").expect("composed");
    assert_eq!(ops_names(&ops), "web_task");
    assert_eq!(
        ops[0].get_str("goal").unwrap(),
        "search for lofi beats on youtube"
    );
}

#[test]
fn open_non_site_then_search_keeps_both_steps() {
    let ops = compose::plan_composed("open notepad and search for cats").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|web_task");
}

#[test]
fn open_then_close_composes() {
    let ops = compose::plan_composed("open notepad and close it").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|wait|close_window");
}

#[test]
fn open_then_go_to_site_opens_site() {
    let ops = compose::plan_composed("open chrome and go to gmail").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|launch_app");
    assert_eq!(ops[1].get_str("url").unwrap(), "https://mail.google.com");
}

#[test]
fn three_step_compose() {
    let ops = compose::plan_composed("open notepad and type hi and save it").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|wait|type|save_file");
}

#[test]
fn preserves_and_inside_text() {
    let ops = compose::plan_composed("open notepad and type hi and bye").expect("composed");
    assert_eq!(ops_names(&ops), "launch_app|wait|type");
    assert_eq!(text_of(&ops[2]), "hi and bye");
}

#[test]
fn does_not_split_search_terms() {
    assert!(compose::plan_composed("search for cats and dogs").is_none());
    let ops = plan::fast_plan("search for cats and dogs");
    assert_eq!(ops_names(&ops), "web_task");
    assert!(ops[0]
        .get_str("goal")
        .unwrap_or_default()
        .contains("cats and dogs"));
}

#[test]
fn dictated_and_is_not_a_conjunction() {
    // Regression: "type hi and bye" must be one type op with the text intact,
    // not a conjunction split and not a bail-out to chat/LLM.
    let ops = plan::fast_plan("type hi and bye");
    assert_eq!(ops_names(&ops), "type");
    assert_eq!(ops[0].get_str("text").unwrap(), "hi and bye");
    let ops = plan::fast_plan("type visit https://x.test/a?b=1.5 and say hi");
    assert_eq!(ops_names(&ops), "type");
    assert_eq!(
        ops[0].get_str("text").unwrap(),
        "visit https://x.test/a?b=1.5 and say hi"
    );
}

#[test]
fn spoken_number_words_open_tabs() {
    let ops = plan::fast_plan("open two tabs");
    assert_eq!(ops.len(), 2);
    assert!(ops.iter().all(|o| o.operation() == "new_tab"));
    let ops = plan::fast_plan("open three new tabs");
    assert_eq!(ops.len(), 3);
    assert!(ops.iter().all(|o| o.operation() == "new_tab"));
    // "open several tabs" must not silently become one tab.
    assert!(plan::fast_plan("open several tabs").is_empty());
}

#[test]
fn single_open_is_not_composed() {
    assert!(compose::plan_composed("open notepad").is_none());
    assert_eq!(ops_names(&plan::fast_plan("open notepad")), "launch_app");
}

#[test]
fn validator_normalizes_open_app_alias() {
    let mut d = serde_json::Map::new();
    d.insert("operation".into(), serde_json::json!("open_app"));
    d.insert("app".into(), serde_json::json!("notepad"));
    let op = Op::pc(d);
    let v = validate::validate_ops(&[op]).expect("valid");
    assert_eq!(v[0].operation(), "launch_app");
    assert_eq!(v[0].get_str("app").unwrap(), "notepad");
}

#[test]
fn validator_rejects_unknown_operation() {
    let mut d = serde_json::Map::new();
    d.insert("operation".into(), serde_json::json!("teleport"));
    let op = Op::pc(d);
    assert!(validate::validate_ops(&[op]).is_err());
}

#[test]
fn validator_rejects_type_without_text() {
    let mut d = serde_json::Map::new();
    d.insert("operation".into(), serde_json::json!("type"));
    let op = Op::pc(d);
    assert!(validate::validate_ops(&[op]).is_err());
}

#[test]
fn validator_auto_confirms_destructive_op() {
    let mut d = serde_json::Map::new();
    d.insert("operation".into(), serde_json::json!("delete"));
    d.insert("path".into(), serde_json::json!("C:/tmp/x.txt"));
    let op = Op::pc(d);
    let v = validate::validate_ops(&[op]).expect("valid");
    assert_eq!(v[0].safety(), "confirm");
}

#[test]
fn validator_accepts_valid_plan() {
    let mut launch = serde_json::Map::new();
    launch.insert("operation".into(), serde_json::json!("launch_app"));
    launch.insert("app".into(), serde_json::json!("notepad"));
    let mut type_op = serde_json::Map::new();
    type_op.insert("operation".into(), serde_json::json!("type"));
    type_op.insert("text".into(), serde_json::json!("hi"));
    let ops = vec![Op::pc(launch), Op::pc(type_op)];
    assert_eq!(validate::validate_ops(&ops).expect("valid").len(), 2);
}

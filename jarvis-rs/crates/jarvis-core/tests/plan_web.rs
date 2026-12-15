use jarvis_core::plan::fast_plan;
use jarvis_core::Op;

fn names(ops: &[Op]) -> String {
    ops.iter().map(Op::operation).collect::<Vec<_>>().join("|")
}

fn field(op: &Op, key: &str) -> String {
    op.get_str(key).unwrap_or_default().to_string()
}

#[test]
fn web_type_cleans_target_and_keeps_case() {
    let ops = fast_plan(r#"type "Hello from JARVIS" in the Name field"#);
    assert_eq!(names(&ops), "web_type");
    assert_eq!(field(&ops[0], "target"), "name");
    assert_eq!(field(&ops[0], "text"), "Hello from JARVIS");
}

#[test]
fn web_fill_preserves_value_case() {
    let ops = fast_plan("set Country to CA");
    assert_eq!(names(&ops), "web_fill");
    assert_eq!(field(&ops[0], "target"), "country");
    assert_eq!(field(&ops[0], "value"), "CA");
}

#[test]
fn check_and_uncheck_map_to_web_ops() {
    let check = fast_plan("check Remember");
    assert_eq!(names(&check), "web_check");
    assert_eq!(field(&check[0], "target"), "remember");

    let uncheck = fast_plan("uncheck Remember");
    assert_eq!(names(&uncheck), "web_uncheck");
    assert_eq!(field(&uncheck[0], "target"), "remember");
}

#[test]
fn tab_new_and_ordinals() {
    let new = fast_plan("open a new tab");
    assert_eq!(names(&new), "web_tab");
    assert_eq!(field(&new[0], "tab_action"), "new");

    let first = fast_plan("switch to the first tab");
    assert_eq!(names(&first), "web_tab");
    assert_eq!(field(&first[0], "tab_action"), "switch");
    assert_eq!(field(&first[0], "tab_id"), "first");

    let third = fast_plan("close the third tab");
    assert_eq!(names(&third), "web_tab");
    assert_eq!(field(&third[0], "tab_action"), "close");
    assert_eq!(field(&third[0], "tab_id"), "third");
}

#[test]
fn navigation_and_screenshot_ops() {
    assert_eq!(names(&fast_plan("go back")), "web_back");
    assert_eq!(names(&fast_plan("go forward")), "web_forward");
    assert_eq!(names(&fast_plan("reload the page")), "web_reload");
    assert_eq!(names(&fast_plan("screenshot the page")), "web_screenshot");
}

#[test]
fn search_is_not_split() {
    let ops = fast_plan("search for cats and dogs");
    assert_eq!(names(&ops), "web_task");
    assert!(field(&ops[0], "goal").contains("cats and dogs"));
}

#[test]
fn check_weather_and_disk_are_not_checkboxes() {
    assert_eq!(names(&fast_plan("check the weather")), "web_task");
    assert_eq!(names(&fast_plan("check disk space")), "get_system_health");
}

#[test]
fn stories_are_chat() {
    for text in [
        "tell me a story",
        "tell me something interesting",
        "make up a story",
    ] {
        let ops = fast_plan(text);
        assert_eq!(names(&ops), "chat", "{text}");
        assert_eq!(field(&ops[0], "topic"), "story");
    }
}

//! How rules are laid out: which comment is whose, and that changing, moving
//! or removing a rule leaves everything else of the source as it was.
use rivulet_config::{FactoryLookup, edit_source, parse_patch, rule_layout};
use rivulet_core::component::{ComponentKind, SettingsFactory};
use serde_json::{Value, json};

struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
        None
    }
}

fn edit(text: &str, ops: Value) -> String {
    let ops = parse_patch(&ops.to_string()).expect("valid patch");
    edit_source(text, &ops, &Registry).expect("editable source")
}

/// The rules of `text`, as the first domain of each.
fn order(text: &str) -> Vec<String> {
    rules(text)
        .iter()
        .map(|rule| rule["domain"].as_str().unwrap().to_owned())
        .collect()
}

/// The rules of `text`.
fn rules(text: &str) -> Vec<Value> {
    jsonc(text)["rules"].as_array().cloned().unwrap_or_default()
}

fn jsonc(text: &str) -> Value {
    fn value(json: jsonc_parser::JsonValue<'_>) -> Value {
        use jsonc_parser::JsonValue;
        match json {
            JsonValue::String(text) => text.into_owned().into(),
            JsonValue::Array(items) => items.into_iter().map(value).collect(),
            JsonValue::Object(fields) => fields.into_iter().map(|(k, v)| (k, value(v))).collect(),
            _ => unreachable!("not used here"),
        }
    }
    let json = jsonc_parser::parse_to_value(text, &Default::default());
    value(json.expect("JSONC").expect("a value"))
}

const PLACES: &str = include_str!("fixtures/layout/places.jsonc");
const SPREAD: &str = include_str!("fixtures/layout/spread.jsonc");
const LONE: &str = include_str!("fixtures/layout/lone.jsonc");

/// The blocks, `+` for one that is spaced, as `first ^above _below`, and the
/// comments of the rules as `domain: text | beside`.
fn read(text: &str) -> Vec<String> {
    let layout = rule_layout(text, &rules(text)).expect("the same rules");
    let order = order(text);
    let shown =
        |mark: &str, text: Option<String>| text.map_or_else(String::new, |t| format!(" {mark}{t}"));
    let blocks = layout.blocks.into_iter().map(|b| {
        let spaced = if b.spaced { "+" } else { "" };
        let (above, below) = (shown("^", b.above), shown("_", b.below));
        format!("{spaced}{}{above}{below}", order[b.first])
    });
    let comments = layout.comments.into_iter().map(|c| {
        let beside = shown("| ", c.beside);
        format!("{}: {}{beside}", order[c.index], c.text)
    });
    blocks.chain(comments).collect()
}

#[test]
fn a_comment_is_where_it_is_written() {
    let expected = [
        "a ^整份的说明\n\n公司内网，走专线\n  第二行 _这片下面",
        "+c ^---- 国内 ----\n\n单独一条的",
        "d ^夹在中间",
        "+f",
        "g ^逗号前面\n逗号后面\n块注释\n两行 _最后一条下面\n\nthe end",
        "b: 只在行尾 | 只在行尾",
        "c: 单独一条的\n里面的\n字段后面\n和行尾 | 里面的\n字段后面\n和行尾",
        "g: 逗号前面\n逗号后面\n块注释\n两行\n最后一条下面",
    ];
    for text in [PLACES.to_owned(), PLACES.replace('\n', "\r\n")] {
        assert_eq!(read(&text), expected);
    }
    // Only for the rules it was asked about.
    assert_eq!(rule_layout(PLACES, &rules(PLACES)[1..]), None);
    assert_eq!(rule_layout("{}", &[]), Some(Default::default()));
    let line = r#"{"rules": [/* all */ {"domain": "a"}, /* of a */ {"domain": "b"} /* of b */]}"#;
    assert_eq!(read(line), ["a ^all", "a: of a | of a", "b: of b | of b"]);
    // Nothing to tell of rules that are only listed.
    let plain = "{\"rules\": [\n  {\"domain\": \"a\"},\n  {\"domain\": \"b\"}\n]}";
    assert!(read(plain).is_empty());
}

#[test]
fn blank_lines_between_all_rules_are_only_how_they_are_written() {
    assert_eq!(
        read(SPREAD),
        [
            "a ^国内",
            "c ^国外",
            "d ^贴着的",
            "e",
            "b: 行尾 | 行尾",
            "c: 国外",
            "d: 贴着的"
        ]
    );
    let bare = "{\"rules\": [\n  {\"domain\": \"a\"},\n\n  {\"domain\": \"b\"}\n]}";
    assert!(read(bare).is_empty());
    let mut some = bare.replace("]}", ",\n  {\"domain\": \"c\"}\n]}");
    some = some.replace("\n,\n", ",\n");
    assert_eq!(read(&some), ["a", "+b"]);
}

fn remove(index: usize) -> Value {
    json!({"op": "remove_rule", "section": "rules", "rule": index})
}
/// `side` is `before` or `after` the rule at `at`.
fn insert(value: &Value, side: &str, at: usize) -> Value {
    json!({"op": "insert_rule", "section": "rules", side: at, "value": value})
}
/// The rule at `from` moved to the `side` of the one at `at` of the others.
fn moved(text: &str, from: usize, side: &str, at: usize) -> String {
    let rule = &rules(text)[from];
    edit(text, json!([remove(from), insert(rule, side, at)]))
}
/// With another comment for the rule at `index`.
fn commented(text: &str, index: usize, comment: &str) -> String {
    let rule = &rules(text)[index];
    edit(
        text,
        json!([{"op": "replace_rule", "section": "rules", "rule": index,
                "value": rule, "comment": comment}]),
    )
}
/// Checks that `edit` makes `new` of `old` in `source` and changes nothing
/// else, with either kind of line break.
fn expect(source: &str, edit: impl Fn(&str) -> String, changes: &[(&str, &str)]) {
    for newline in ["\n", "\r\n"] {
        let native = |text: &str| text.replace('\n', newline);
        let mut expected = native(source);
        for (old, new) in changes {
            let (old, new) = (native(old), native(new));
            assert_eq!(expected.matches(&old).count(), 1, "{old}");
            expected = expected.replace(&old, &new);
        }
        assert_eq!(edit(&native(source)), expected);
    }
}

#[test]
fn a_comment_is_changed_where_it_is() {
    let change = |source: &str, index: usize, comment: &str, changes: &[(&str, &str)]| {
        expect(source, |text| commented(text, index, comment), changes);
        let out = commented(source, index, comment);
        if !comment.is_empty() {
            assert_eq!(commented(&out, index, comment), out);
        }
    };
    // The only one of its block: above, below or both.
    let own = "上面的\n两行\n下面的";
    change(LONE, 2, own, &[]);
    change(LONE, 2, "上面的\n改过\n下面的", &[("// 两行", "// 改过")]);
    change(
        LONE,
        2,
        "上面的\n两行\n多一行\n下面的",
        &[("// 两行\n", "// 两行\n    // 多一行\n")],
    );
    change(LONE, 2, "上面的\n两行", &[("    // 下面的\n", "")]);
    change(LONE, 2, "下面的", &[("    // 上面的\n    // 两行\n", "")]);
    change(
        LONE,
        2,
        "",
        &[
            ("    // 上面的\n    // 两行\n", ""),
            ("    // 下面的\n", ""),
        ],
    );
    // One of several: on its line, whatever is above them.
    let (a, d) = ("{ \"domain\": \"a\" },", "{ \"domain\": \"d\" },");
    change(LONE, 0, "新的", &[(a, &format!("{a} // 新的"))]);
    change(
        LONE,
        3,
        "一\n二",
        &[(d, &format!("{d} /* 一\n       二 */"))],
    );
    // Without a comma to go after.
    let e = "{ \"domain\": \"e\" }";
    change(LONE, 4, "末尾", &[(e, &format!("{e} // 末尾"))]);
    // On its line and within it.
    change(PLACES, 1, "新的", &[("// 只在行尾", "// 新的")]);
    change(PLACES, 1, "", &[(" // 只在行尾", "")]);
    change(
        PLACES,
        2,
        "单独一条的\n改了\n字段后面\n和行尾",
        &[("// 里面的", "// 改了")],
    );
    change(
        PLACES,
        2,
        "单独一条的\n字段后面",
        &[("      // 里面的\n", ""), (" // 和行尾", "")],
    );
    change(
        PLACES,
        2,
        "",
        &[
            ("    // 单独一条的\n", ""),
            ("      // 里面的\n", ""),
            (" // 字段后面", ""),
            (" // 和行尾", ""),
        ],
    );
    // Beside a rule that is commented out there.
    let marked = "/* {\"domain\": \"old\"} */";
    let last = PLACES.replace("    // 最后一条下面\n", "");
    change(
        &last,
        6,
        "逗号前面\n逗号后面\n块注释\n两行\n新的",
        &[(
            "     * 两行\n     */\n",
            "     * 两行\n     * 新的\n     */\n",
        )],
    );
    assert!(last.contains(marked));
    // Where every rule is set off.
    change(SPREAD, 3, "改了", &[("// 贴着的", "// 改了")]);
    let e = "{ \"domain\": \"e\" }";
    change(SPREAD, 4, "新的", &[(e, &format!("{e} // 新的"))]);
    // Nothing given, nothing touched.
    let rule = &rules(PLACES)[2];
    let same = json!([{"op": "replace_rule", "section": "rules", "rule": 2, "value": rule}]);
    assert_eq!(edit(PLACES, same), PLACES);
}

#[test]
fn rules_on_one_line_keep_their_comments_within_it() {
    let text = r#"{"rules": [{"domain": "a"}, {"domain": "b"}], "final": "x"}"#;
    let out = commented(text, 0, "first */ one");
    assert_eq!(
        out,
        r#"{"rules": [{"domain": "a"} /* first * / one */, {"domain": "b"}], "final": "x"}"#
    );
    let out = commented(&commented(&out, 0, "short"), 1, "of b");
    assert_eq!(
        out,
        r#"{"rules": [{"domain": "a"} /* short */, {"domain": "b"} /* of b */], "final": "x"}"#
    );
    assert_eq!(
        moved(&out, 0, "after", 0),
        r#"{"rules": [{"domain": "b"} /* of b */, {"domain": "a"} /* short */], "final": "x"}"#
    );
    assert_eq!(moved(&moved(&out, 0, "after", 0), 1, "before", 0), out);
    assert_eq!(commented(&commented(&out, 0, ""), 1, ""), text);
    assert_eq!(
        edit(&out, json!([remove(1)])),
        r#"{"rules": [{"domain": "a"} /* short */], "final": "x"}"#
    );
}

#[test]
fn what_would_read_as_a_rule_turned_off_is_refused() {
    let patch = |comment: &str| {
        json!([{"op": "insert_rule", "section": "rules", "value": {"domain": "x"},
                "comment": comment}])
        .to_string()
    };
    let errors = parse_patch(&patch("old:\n{\"domain\": \"y\"},")).unwrap_err();
    assert_eq!(errors[0].path, "/0/comment");
    assert_eq!(errors[0].reason().code.as_str(), "rules.commented_out");
    let title = block(0, None, "above", "// old\n{\"domain\": \"y\"}");
    let errors = parse_patch(&json!([title]).to_string()).unwrap_err();
    assert_eq!(errors[0].path, "/0/above");
    let nothing = json!([{"op": "set_rule_block", "section": "rules", "first": 0}]);
    assert!(parse_patch(&nothing.to_string()).is_err());
    assert!(parse_patch(&patch("{y} and \"z\"")).is_ok());
    assert!(parse_patch(&patch("line\nline")).is_ok());
}

#[test]
fn a_removed_rule_takes_only_its_own_comment() {
    let without = |source: &str, index: usize, changes: &[(&str, &str)]| {
        expect(source, |text| edit(text, json!([remove(index)])), changes);
    };
    let line = |domain: &str| format!("    {{ \"domain\": \"{domain}\" }},\n");
    without(LONE, 0, &[(&line("a"), "")]);
    without(LONE, 1, &[(&line("b"), "")]);
    without(
        LONE,
        2,
        &[(
            &format!("    // 上面的\n    // 两行\n{}    // 下面的\n\n", line("c")),
            "",
        )],
    );
    // The one before has no comma then, as the last one had none.
    let last = "    { \"domain\": \"d\" },\n    { \"domain\": \"e\" }\n";
    without(LONE, 4, &[(last, "    { \"domain\": \"d\" }\n")]);
    // What is above several stays, also when the first one goes.
    let a = "    { \"domain\": \"a\", \"to\": \"x\" },\n";
    let b = "    { \"domain\": \"b\", \"to\": \"x\" }, // 只在行尾\n";
    without(PLACES, 0, &[(a, "")]);
    without(PLACES, 1, &[(b, "")]);
    // It goes with the last of them.
    let above = "    // 公司内网，走专线\n    //   第二行\n";
    let both = format!("{above}{a}{b}    // 这片下面\n\n");
    let gone = |text: &str| edit(text, json!([remove(0), remove(0)]));
    expect(PLACES, gone, &[(&both, "")]);
    // Where every rule is set off, the blank line goes along.
    without(SPREAD, 1, &[("    { \"domain\": \"b\" }, // 行尾\n\n", "")]);
    without(
        SPREAD,
        3,
        &[("    // 贴着的\n    { \"domain\": \"d\" },\n\n", "")],
    );
    without(SPREAD, 0, &[("    { \"domain\": \"a\" },\n\n", "")]);
    without(
        SPREAD,
        4,
        &[("\"d\" },\n\n    { \"domain\": \"e\" }\n", "\"d\" }\n")],
    );
}

#[test]
fn a_moved_rule_goes_to_the_block_it_is_put_in() {
    let to = |from: usize, side: &'static str, at: usize, changes: &[(&str, &str)]| {
        expect(LONE, |text| moved(text, from, side, at), changes);
    };
    let line = |domain: &str| format!("    {{ \"domain\": \"{domain}\" }},\n");
    let (a, b, c, d) = (line("a"), line("b"), line("c"), line("d"));
    // The end of one block and the start of the next are two places, and
    // the blank line stays.
    to(0, "after", 0, &[(&format!("{a}{b}"), &format!("{b}{a}"))]);
    let above = "    // 上面的\n";
    to(0, "before", 1, &[(&a, ""), (above, &format!("{a}{above}"))]);
    to(0, "after", 1, &[(&a, ""), (&c, &format!("{c}{a}"))]);
    to(0, "before", 2, &[(&a, ""), (&d, &format!("{a}{d}"))]);
    // One with a block of its own brings its comment, on its line: above it
    // that would be about others, too.
    let own = format!("    // 上面的\n    // 两行\n{c}    // 下面的\n\n");
    let beside = "    { \"domain\": \"c\" }, /* 上面的\n       两行\n       下面的 */\n";
    to(2, "after", 0, &[(&own, ""), (&a, &format!("{a}{beside}"))]);
    to(2, "before", 2, &[(&own, ""), (&d, &format!("{beside}{d}"))]);
    // To the end, and a last one without a comma to the start.
    let e = "    { \"domain\": \"e\" }\n";
    to(
        0,
        "after",
        3,
        &[
            (&a, ""),
            (
                e,
                &format!("{}{}\n", line("e"), a.trim_end().trim_end_matches(',')),
            ),
        ],
    );
    to(
        4,
        "before",
        0,
        &[
            (
                &format!("{d}{e}"),
                &format!("{}\n", d.trim_end().trim_end_matches(',')),
            ),
            (&a, &format!("{}{a}", line("e"))),
        ],
    );
    // Unless nothing follows it there.
    let end = "    // 上面的\n    // 两行\n    { \"domain\": \"c\" }\n    // 下面的\n";
    to(
        2,
        "after",
        3,
        &[(&own, ""), (e, &format!("{}{end}", line("e")))],
    );
    // Each with a comment of its own above it.
    let each = |order: &[&str]| {
        let rules: Vec<String> = (order.iter())
            .map(|d| format!("    // of {d}\n    {{ \"domain\": \"{d}\" }}"))
            .collect();
        format!("{{\n  \"rules\": [\n{}\n  ]\n}}\n", rules.join(",\n"))
    };
    let three = each(&["a", "b", "c"]);
    assert_eq!(moved(&three, 2, "before", 0), each(&["c", "a", "b"]));
    assert_eq!(moved(&three, 2, "before", 1), each(&["a", "c", "b"]));
    assert_eq!(moved(&three, 0, "before", 1), each(&["b", "a", "c"]));
    assert_eq!(moved(&three, 0, "after", 0), each(&["b", "a", "c"]));
    assert_eq!(moved(&three, 0, "after", 1), each(&["b", "c", "a"]));
    let all = rules(&three);
    let turned: Vec<&Value> = all.iter().rev().collect();
    assert_eq!(
        edit(
            &three,
            json!([{"op": "set", "section": "rules", "value": turned}])
        ),
        each(&["c", "b", "a"])
    );
    // Where every rule is set off, it is again.
    let d = "    // 贴着的\n    { \"domain\": \"d\" },\n\n";
    let first = "    { \"domain\": \"a\" },\n\n";
    expect(
        SPREAD,
        |text| moved(text, 3, "before", 1),
        &[(d, ""), (first, &format!("{first}{d}"))],
    );
    // Also when only one is left in between.
    let two = "{\n  \"rules\": [\n    // a\n    {\"domain\": \"a\"},\n\n    // b\n    {\"domain\": \"b\"}\n  ]\n}\n";
    let turned = "{\n  \"rules\": [\n    // b\n    {\"domain\": \"b\"},\n\n    // a\n    {\"domain\": \"a\"}\n  ]\n}\n";
    assert_eq!(moved(two, 0, "after", 0), turned);
    assert_eq!(moved(two, 1, "before", 0), turned);
    assert_eq!(moved(turned, 0, "after", 0), two);
}

#[test]
fn a_new_rule_joins_the_block_it_is_put_in() {
    let new = json!({"domain": "n"});
    let text = |comment: &str| format!("    {{ \"domain\": \"n\" }},{comment}\n");
    let add = |side: &'static str, at: usize, changes: &[(&str, &str)]| {
        let new = &new;
        expect(
            LONE,
            |text| edit(text, json!([insert(new, side, at)])),
            changes,
        );
    };
    let line = |domain: &str| format!("    {{ \"domain\": \"{domain}\" }},\n");
    let b = line("b");
    add("after", 1, &[(&b, &format!("{b}{}", text("")))]);
    let above = "    // 上面的\n";
    add("before", 2, &[(above, &format!("{}{above}", text("")))]);
    let commented = |text: &str| {
        let mut op = insert(&new, "before", 1);
        op["comment"] = "新加的".into();
        edit(text, json!([op]))
    };
    expect(
        LONE,
        commented,
        &[(&b, &format!("{}{b}", text(" // 新加的")))],
    );
    // Where every rule is set off, it is too, and takes nothing of others.
    let d = "    // 贴着的\n";
    expect(
        SPREAD,
        |text| edit(text, json!([insert(&new, "before", 3)])),
        &[(d, &format!("{}\n{d}", text("")))],
    );
    let last = "    { \"domain\": \"e\" }\n";
    let end = "    { \"domain\": \"e\" },\n\n    { \"domain\": \"n\" }\n";
    expect(
        SPREAD,
        |text| edit(text, json!([insert(&new, "after", 4)])),
        &[(last, end)],
    );
    // At the end it is not under what is said of the last one alone.
    for (last, below) in [
        ("// of a\n    { \"domain\": \"a\" }", ""),
        ("{ \"domain\": \"a\" }", "    // of a\n"),
    ] {
        let text = format!("{{\n  \"rules\": [\n    {last}\n{below}  ]\n}}\n");
        let own = format!(
            "{{\n  \"rules\": [\n    {last},\n{below}\n    {{ \"domain\": \"n\" }}\n  ]\n}}\n"
        );
        let add = json!([{"op": "insert_rule", "section": "rules", "value": new}]);
        assert_eq!(edit(&text, add), own);
    }
    let plain = "{\n  \"rules\": [\n    { \"domain\": \"a\" }\n  ]\n}\n";
    let add = json!([{"op": "insert_rule", "section": "rules", "value": new}]);
    let joined = plain.replace(" }\n", " },\n    { \"domain\": \"n\" }\n");
    assert_eq!(edit(plain, add), joined);
}

/// The operation for the rules from `first` to `last`.
fn block(first: usize, last: Option<usize>, side: &str, comment: &str) -> Value {
    let mut op = json!({"op": "set_rule_block", "section": "rules", "first": first, side: comment});
    if let Some(last) = last {
        op["last"] = last.into();
    }
    op
}
fn try_edit(text: &str, op: &Value) -> Result<String, String> {
    let ops = parse_patch(&json!([op]).to_string()).expect("valid patch");
    edit_source(text, &ops, &Registry).map_err(|e| e[0].reason().code.as_str().to_owned())
}
fn written(source: &str, op: Value, changes: &[(&str, &str)]) {
    expect(source, |text| try_edit(text, &op).unwrap(), changes);
}

#[test]
fn the_comment_of_a_block_is_changed_where_it_is() {
    let titled = "    // 公司内网，走专线\n    //   第二行\n";
    let both = "整份的说明\n\n公司内网，走专线\n  第二行";
    // On the line of the bracket, too.
    let new = "整份\n\n公司内网，走专线\n  第二行\n第三行";
    let changes = [
        ("// 整份的说明", "// 整份"),
        (titled, &format!("{titled}    // 第三行\n")),
    ];
    written(PLACES, block(0, None, "above", new), &changes);
    // Any rule of the block will do without a last one.
    let op = json!({"op": "set_rule_block", "section": "rules", "first": 0, "last": 1, "above": both, "below": "到此"});
    written(PLACES, op, &[("// 这片下面", "// 到此")]);
    written(
        PLACES,
        block(0, None, "above", ""),
        &[(" // 整份的说明", ""), (titled, "")],
    );
    written(
        PLACES,
        block(0, None, "below", ""),
        &[("    // 这片下面\n\n", "\n")],
    );
    // A block comment stays one.
    written(
        PLACES,
        block(6, None, "above", "逗号前面\n逗号后面\n块注释\n三行"),
        &[("* 两行", "* 三行")],
    );
    // Nothing in between is left when the title goes: a blank line is.
    let between = "    }, // 和行尾\n    // 夹在中间\n";
    written(
        PLACES,
        block(3, None, "above", ""),
        &[(between, "    }, // 和行尾\n\n")],
    );
    // One is added where there is none.
    let gap = "\n\n    { \"domain\": \"d\" }";
    let op = block(3, None, "above", "新的\n\n两段");
    written(
        LONE,
        op,
        &[(
            gap,
            "\n\n    // 新的\n    //\n    // 两段\n    { \"domain\": \"d\" }",
        )],
    );
    let op = block(0, None, "below", "到这里");
    written(LONE, op, &[("\"b\" },\n", "\"b\" },\n    // 到这里\n")]);
    let end = "    { \"domain\": \"e\" }\n";
    written(
        LONE,
        block(3, None, "below", "完"),
        &[(end, &format!("{end}    // 完\n"))],
    );
}

#[test]
fn rules_are_made_a_block_of_their_own() {
    let plain = "{\n  \"rules\": [\n    {\"domain\": \"a\"},\n    {\"domain\": \"b\"},\n    {\"domain\": \"c\"},\n    {\"domain\": \"d\"}\n  ]\n}\n";
    let line = |name: &str| format!("    {{\"domain\": \"{name}\"}},\n");
    let (a, b, c) = (line("a"), line("b"), line("c"));
    let above = |rule: &str| format!("    // 新\n{rule}");
    let changes = [
        (&*b, &*format!("\n{}", above(&b))),
        (&*c, &*format!("{c}\n")),
    ];
    written(plain, block(1, Some(2), "above", "新"), &changes);
    written(plain, block(0, Some(3), "above", "新"), &[(&a, &above(&a))]);
    let changes = [(&*a, &*above(&a)), (&*b, &*format!("{b}\n"))];
    written(plain, block(0, Some(1), "above", "新"), &changes);
    written(
        plain,
        block(2, None, "above", "新"),
        &[(&c, &format!("\n{}", above(&c)))],
    );
    // Blank lines among them go, and no second one comes beside another.
    let spaced = plain.replace(&b, &format!("{b}\n"));
    let changes = [
        (&*b, &*format!("\n{}", above(&b))),
        ("\n\n    {\"domain\": \"c\"}", "\n    {\"domain\": \"c\"}"),
    ];
    written(&spaced, block(1, Some(3), "above", "新"), &changes);
    written(
        &spaced,
        block(2, Some(3), "above", "新"),
        &[(&c, &above(&c))],
    );

    // The rest of a block keeps its comment.
    let titled = plain.replace(&a, &format!("    // 老\n{a}"));
    let out = try_edit(&titled, &block(2, Some(3), "above", "新")).unwrap();
    assert_eq!(read(&out), ["a ^老", "+c ^新"]);
    for (first, last) in [(0, 1), (1, 2)] {
        let refused = try_edit(&titled, &block(first, Some(last), "above", "新"));
        assert_eq!(refused.unwrap_err(), "rules.comment_shared");
    }
    // What is at the end of all of them is of the last block.
    let ended = plain.replace("\n  ]", "\n\n    // 完\n  ]");
    let out = try_edit(&ended, &block(1, Some(2), "above", "新")).unwrap();
    assert_eq!(read(&out), ["a", "+b ^新", "+d _完", "d: 完"][..3]);
    let refused = try_edit(LONE, &block(1, Some(2), "above", "新"));
    assert_eq!(refused.unwrap_err(), "rules.comment_between");

    // On one line there is no place for it, so each gets its own.
    let inline = "{\"rules\": [{\"domain\": \"a\"}, {\"domain\": \"b\"} /* b */]}";
    let out = try_edit(inline, &block(1, Some(1), "above", "新")).unwrap();
    assert_eq!(
        out,
        "{\"rules\": [\n  {\"domain\": \"a\"},\n\n  // 新\n  {\"domain\": \"b\"} /* b */\n]}"
    );
}

/// There a blank line tells nothing, so where a block ends has to be told
/// another way.
#[test]
fn blocks_are_made_where_every_rule_is_set_off() {
    // Up to the next comment, or of one rule, it can be told as it is.
    let c = "    // 国外\n\n";
    written(
        SPREAD,
        block(2, None, "above", "海外"),
        &[(c, "    // 海外\n\n")],
    );
    let b = "\n    { \"domain\": \"b\" }";
    written(
        SPREAD,
        block(1, None, "above", "新"),
        &[(b, "\n    // 新\n    { \"domain\": \"b\" }")],
    );
    let bare = "{\"rules\": [\n  {\"domain\": \"a\"},\n\n  {\"domain\": \"b\"},\n\n  {\"domain\": \"c\"},\n\n  {\"domain\": \"d\"}\n]}";
    let last = "\n\n  {\"domain\": \"c\"}";
    written(
        bare,
        block(2, Some(3), "above", "新"),
        &[(last, "\n\n  // 新\n\n  {\"domain\": \"c\"}")],
    );
    // Else only rules of different blocks are set off from now on.
    let out = try_edit(bare, &block(0, Some(1), "above", "新")).unwrap();
    assert_eq!(
        out,
        "{\"rules\": [\n  // 新\n  {\"domain\": \"a\"},\n  {\"domain\": \"b\"},\n\n  {\"domain\": \"c\"},\n  {\"domain\": \"d\"}\n]}"
    );
    assert_eq!(read(&out), ["a ^新", "+c"]);
    // So it is when a title goes and the rules under it are not to come
    // under the one before.
    let out = try_edit(SPREAD, &block(2, None, "above", "")).unwrap();
    assert_eq!(
        read(&out),
        [
            "a ^国内",
            "+c",
            "+d ^贴着的",
            "+e",
            "b: 行尾 | 行尾",
            "d: 贴着的"
        ]
    );
}

/// Whatever way rules are written, the others keep what they are under.
#[test]
fn only_the_block_asked_for_gets_another_comment() {
    let mut dice = Dice(11);
    let (mut done, mut refused, mut odd) = (0, 0, 0);
    for round in 0..8000 {
        let text = anyhow(&mut dice);
        let old = rules(&text);
        let whose = |text: &str| -> Vec<(Option<String>, Option<String>)> {
            let blocks = rule_layout(text, &old).expect("the same rules").blocks;
            let of = |at: usize| blocks.iter().rfind(|b| b.first <= at);
            let sides = |at| of(at).map(|b| (b.above.clone(), b.below.clone()));
            (0..old.len())
                .map(|at| sides(at).unwrap_or_default())
                .collect()
        };
        let before = whose(&text);
        // Whether what is at the end is set off from the last rule.
        let lines = text
            .lines()
            .map(str::trim)
            .skip_while(|line| !line.contains(&format!("\"r{}\"", old.len() - 1)));
        let mut lines = lines
            .skip(1)
            .skip_while(|line| line.starts_with(['}', '*']));
        let end =
            lines.find(|line| line.is_empty() || line.starts_with("/*") || line.contains('#'));
        let loose = end.is_some_and(str::is_empty);
        let first = dice.roll(old.len());
        let last = first + dice.roll(old.len() - first);
        let side = ["above", "below"][dice.roll(2)];
        let new = ["", "#new.", "#new.\n\n  more"][dice.roll(3)];
        let op = block(first, Some(last), side, new);
        let out = match try_edit(&text, &op) {
            Ok(out) => out,
            Err(why) => {
                if side == "below" || new.is_empty() {
                    continue;
                }
                // Only for the comment of others, or one between them.
                let blocks = rule_layout(&text, &old).unwrap().blocks;
                let of = |at: usize| blocks.iter().rposition(|b| b.first <= at);
                let (Some(from), Some(to)) = (of(first), of(last)) else {
                    panic!("{round}: {why} {first}-{last} {text}");
                };
                let end = blocks.get(to + 1).map_or(old.len(), |b| b.first);
                let between =
                    (from..to).any(|b| blocks[b].below.is_some() || blocks[b + 1].above.is_some());
                let others = blocks[from].first < first && blocks[from].below.is_some()
                    || last + 1 < end && blocks[to].above.is_some();
                let reason = if between {
                    "rules.comment_between"
                } else {
                    "rules.comment_shared"
                };
                assert_eq!(why, reason, "{round}: {first}-{last} {text}");
                // Or where it would leave a blank line between any two rules,
                // which then tells the other blocks apart no longer.
                odd += usize::from(!between && !others);
                refused += 1;
                continue;
            }
        };
        done += 1;
        assert_eq!(rules(&out), old, "{round}: {text}{out}");
        let after = whose(&out);
        for at in 0..old.len() {
            let mut expected = before[at].clone();
            if (first..=last).contains(&at) {
                expected = after[first].clone();
                let given = Some(new.to_owned()).filter(|new| !new.is_empty());
                let now = if side == "above" {
                    &expected.0
                } else {
                    &expected.1
                };
                assert_eq!(*now, given, "{round}: {side} {first}-{last} {text}{out}");
            }
            if loose
                && at < first
                && before[at].1 == before[old.len() - 1].1
                && after[at].1.is_none()
            {
                expected.1 = None;
            }
            assert_eq!(
                after[at], expected,
                "{round}: {side} {first}-{last} {text}{out}"
            );
        }
        let gone = if side == "above" {
            &before[first].0
        } else {
            &before[last].1
        };
        let gone = marks(gone.as_deref().unwrap_or_default());
        for mark in marks(&text) {
            let left = marks(&out).contains(&mark);
            assert!(left || gone.contains(&mark), "{round}: {mark} {text}{out}");
        }
        assert_eq!(out.matches("old").count(), text.matches("old").count());
        assert!(
            doubled(&out) <= doubled(&text),
            "{round}: {side} {first}-{last} {text}{out}"
        );
        assert_eq!(try_edit(&out, &op).as_ref(), Ok(&out), "{round}: {text}");
        if text.contains("\r\n") {
            assert!(!out.replace("\r\n", "").contains('\n'), "{round}: {out}");
        }
    }
    assert!(
        done > 4000 && refused > 400,
        "{done} done, {refused} refused"
    );
    assert!(odd * 200 < done, "{odd} of {done}");
}

/// A small generator, the same on every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % sides
    }
}

/// Some way to write rules, each comment once: `#0`, `#1` and so on.
fn anyhow(dice: &mut Dice) -> String {
    let mut marks = 0;
    let mut comment = |dice: &mut Dice, line: bool| {
        marks += 1;
        match dice.roll(if line { 4 } else { 1 }) {
            0 => format!("/* #{marks}. */"),
            1 => format!("/*\n     * #{marks}.\n     */"),
            _ => format!("// #{marks}."),
        }
    };
    let between = |dice: &mut Dice, comment: &mut dyn FnMut(&mut Dice, bool) -> String| {
        let mut out = String::new();
        if dice.roll(3) == 0 {
            out += &format!(" {}", comment(dice, true));
        }
        for _ in 0..dice.roll(4) {
            out += "\n";
            match dice.roll(6) {
                0 | 1 if !out.ends_with("\n\n") => {}
                2 => out += "    // {\"domain\": \"old\"},",
                _ => out += &format!("    {}", comment(dice, true)),
            }
        }
        out
    };
    let count = 1 + dice.roll(6);
    let inline = dice.roll(6) == 0;
    let mut out = String::from("{\n  \"rules\": [");
    for i in 0..count {
        let rule = match dice.roll(4) {
            0 => format!("{{ \"domain\": \"r{i}\" {} }}", comment(dice, false)),
            1 => format!(
                "{{\n      {}\n      \"domain\": \"r{i}\" // #in{i}.\n    }}",
                comment(dice, true)
            ),
            _ => format!("{{\"domain\": \"r{i}\"}}"),
        };
        if inline {
            let before = if dice.roll(3) == 0 {
                comment(dice, false) + " "
            } else {
                String::new()
            };
            out += &format!("{before}{rule}");
            out += if i + 1 < count { ", " } else { "" };
            continue;
        }
        if i == 0 {
            out += &between(dice, &mut comment);
        }
        out += &format!("\n    {rule}");
        if i + 1 < count || dice.roll(3) == 0 {
            out += ",";
        }
        out += &between(dice, &mut comment);
    }
    out += if inline { "]\n}\n" } else { "\n  ]\n}\n" };
    if dice.roll(4) == 0 {
        out = out.replace('\n', "\r\n");
    }
    out
}

/// The comments in `text`, by their numbers.
fn marks(text: &str) -> Vec<String> {
    let mut found: Vec<String> = text
        .split('#')
        .skip(1)
        .map(|rest| rest.split('.').next().unwrap().to_owned())
        .collect();
    found.sort();
    found
}
fn own(text: &str, index: usize) -> (String, Option<String>) {
    let layout = rule_layout(text, &rules(text)).unwrap();
    let comment = layout.comments.into_iter().find(|c| c.index == index);
    comment.map_or_else(Default::default, |c| (c.text, c.beside))
}
/// How many blank lines follow another.
fn doubled(text: &str) -> usize {
    let text = text.replace('\r', "");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines
        .windows(2)
        .filter(|w| w[0].is_empty() && w[1].is_empty())
        .count()
}

#[test]
fn however_rules_are_written_nothing_else_is_lost_or_changed() {
    let mut dice = Dice(7);
    for round in 0..8000 {
        let text = anyhow(&mut dice);
        let old = rules(&text);
        let at = dice.roll(old.len());
        let (mine, _) = own(&text, at);
        let mut expected = old.clone();
        let mut left = marks(&text);
        let without = |left: &mut Vec<String>, gone: &str| {
            let gone = marks(gone);
            left.retain(|mark| !gone.contains(mark));
        };
        let side = ["before", "after"][dice.roll(2)];
        // Which rules are the same ones after it, by their new places.
        let out = match dice.roll(5) {
            0 => {
                expected.remove(at);
                without(&mut left, &mine);
                edit(&text, json!([remove(at)]))
            }
            1 => {
                let new = json!({"domain": "new"});
                if dice.roll(4) == 0 {
                    expected.push(new.clone());
                    let last = json!({"op": "insert_rule", "section": "rules", "value": new});
                    edit(&text, json!([last]))
                } else {
                    expected.insert(at + usize::from(side == "after"), new.clone());
                    edit(&text, json!([insert(&new, side, at)]))
                }
            }
            2 if old.len() > 1 => {
                let rule = expected.remove(at);
                let to = dice.roll(expected.len());
                expected.insert(to + usize::from(side == "after"), rule);
                moved(&text, at, side, to)
            }
            3 => {
                // Several at once.
                for i in (1..expected.len()).rev() {
                    expected.swap(i, dice.roll(i + 1));
                }
                edit(
                    &text,
                    json!([{"op": "set", "section": "rules", "value": expected}]),
                )
            }
            _ => {
                let new = ["", "#new.", "#new.\nline", "line\n\n#new."][dice.roll(4)];
                let lines: Vec<&str> = mine.lines().collect();
                let keep = dice.roll(lines.len() + 1);
                let mut comment = lines[..keep].join("\n");
                if !(comment.is_empty() || new.is_empty()) {
                    comment.push('\n');
                }
                comment.push_str(new);
                let out = commented(&text, at, &comment);
                let (now, _) = own(&out, at);
                if now == comment.trim() {
                    assert_eq!(commented(&out, at, &comment), out, "{text}");
                } else {
                    // Its own above it is gone, so the title further up is
                    // about it alone.
                    let title = now.strip_suffix(comment.trim()).unwrap_or_default();
                    assert!(!title.is_empty(), "{round}: {now:?} {text}{out}");
                    let mine = marks(&mine);
                    assert!(marks(title).iter().all(|mark| !mine.contains(mark)));
                }
                without(&mut left, &mine);
                left.extend(marks(&comment));
                left.sort();
                out
            }
        };
        assert_eq!(rules(&out), expected, "{round}: {text}{out}");
        assert_eq!(marks(&out), left, "{round}: {text}{out}");
        assert!(doubled(&out) <= doubled(&text), "{round}: {text}{out}");
        assert_eq!(
            out.matches("old").count(),
            text.matches("old").count(),
            "{round}: {text}{out}"
        );
        if text.contains("\r\n") {
            assert!(!out.replace("\r\n", "").contains('\n'), "{round}: {out}");
        } else {
            assert!(!out.contains('\r'));
        }
    }
}

#[test]
fn a_single_rules_heading_cannot_merge_with_its_destination() {
    for before in ["", "\n"] {
        for below in ["", "  // foot\n\n"] {
            let text = format!(
                r#"{{"rules": [
  // group
  {{"domain":"a"}},
  {{"domain":"b"}},
{before}  // own
  {{"domain":"c"}}, // beside
{below}  // next
  {{"domain":"d"}}
]}}"#
            );
            let removed = edit(&text, json!([remove(2)]));
            assert_eq!(
                read(&removed),
                [
                    "a ^group",
                    if below.is_empty() && before.is_empty() {
                        "d ^next"
                    } else {
                        "+d ^next"
                    },
                    "d: next"
                ],
                "{removed}"
            );
            let out = moved(&text, 2, "before", 0);
            assert_eq!(order(&out), ["c", "a", "b", "d"]);
            assert_eq!(own(&out, 0).0, own(&text, 2).0, "{out}");
            assert_eq!(own(&out, 3).0, "next", "{out}");
            assert_eq!(
                rule_layout(&out, &rules(&out)).unwrap().blocks[0]
                    .above
                    .as_deref(),
                Some("group"),
                "{out}"
            );

            // The group title stays with its last member, then leaves with it.
            let one = edit(&text, json!([remove(1)]));
            assert_eq!(own(&one, 0).0, "group", "{one}");
            let gone = edit(&one, json!([remove(0)]));
            assert!(!gone.contains("group"), "{gone}");
            let out = moved(&one, 0, "before", 1);
            assert_eq!(own(&out, 1).0, "group", "{out}");
            assert_eq!(own(&out, 2).0, "next", "{out}");
        }
    }
}

#[test]
fn a_move_within_a_pair_keeps_the_heading_over_both_rules() {
    let text = r#"{"rules": [
  // group
  {"domain":"a"}, // first
  {"domain":"b"}, // second
  // next
  {"domain":"c"}
]}"#;
    let mut lines: Vec<_> = text.lines().collect();
    lines.swap(2, 3);
    let expected = lines.join("\n");
    let all = rules(text);
    let legacy = json!([
        remove(1),
        insert(&all[1], "after", 0),
        remove(0),
        insert(&all[0], "after", 0)
    ]);
    assert_eq!(edit(text, legacy), expected);
    assert_eq!(moved(text, 1, "before", 0), expected);
}

#[test]
fn a_detached_heading_stays_apart_from_the_comment_that_moves() {
    let text = r#"{"rules": [
  // one
  {"domain":"a"},

  // two

  {"domain":"b"},

  // three

  {"domain":"c"}
]}"#;
    let out = moved(text, 0, "before", 1);
    assert_eq!(order(&out), ["b", "a", "c"]);
    assert_eq!(own(&out, 1).0, "one", "{out}");
    assert_eq!(own(&out, 2).0, "three", "{out}");
    let removed = edit(text, json!([remove(1)]));
    assert_eq!(
        read(&removed),
        ["a ^one", "c ^three", "a: one", "c: three"],
        "{removed}"
    );
}

#[test]
fn a_footer_never_becomes_the_footer_of_other_rules() {
    let text = r#"{"rules":[
  {"domain":"a"},
  {"domain":"b"},

  {"domain":"c"},
  // only c

  // others
  {"domain":"d"}
]}"#;
    let out = moved(text, 2, "after", 2);
    assert_eq!(own(&out, 3).0, "only c", "{out}");
    assert_eq!(
        read(&out),
        ["a", "+d ^others", "c: only c | only c"],
        "{out}"
    );
}

#[test]
fn a_heading_on_the_bracket_leaves_with_its_only_rule() {
    let text = r#"{"rules":[ // first
  {"domain":"a"}, // beside
  // second
  {"domain":"b"},
  {"domain":"c"}
]}"#;
    let deleted = edit(text, json!([remove(0)]));
    assert_eq!(read(&deleted), ["b ^second"], "{deleted}");
    let out = moved(text, 0, "after", 0);
    assert_eq!(own(&out, 1).0, "first\nbeside", "{out}");
    assert_eq!(read(&out)[0], "b ^second", "{out}");
    assert_eq!(
        commented(text, 0, "changed\nbeside"),
        text.replace("// first", "// changed")
    );
}

#[test]
fn a_title_moved_above_a_shared_footer_does_not_take_it() {
    let text = r#"{"rules":[
  {"domain":"a"},
  {"domain":"b"},
  // group footer

  {"domain":"c"},
  // only d
  {"domain":"d"}
]}"#;
    let out = moved(text, 3, "after", 1);
    assert_eq!(own(&out, 2).0, "only d", "{out}");
    assert_eq!(read(&out)[0], "a _group footer", "{out}");
}

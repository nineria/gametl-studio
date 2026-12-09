//! Control-code grammar and translation-output validation (guide §5.2 edge cases).
use crate::text::masking::{Masked, PRESERVE, SINGLE, Verdict, mask, shows_text, validate_output};
use crate::text::{
    check_final, clean_title, detect_source_language, has_japanese, has_japanese_prose, normalize_punctuation,
};
use crate::translation::prompt::system_prompt;

const REFLOW: &str = "reflow";

fn v_in(src: &str, out: impl Fn(&Masked) -> String, policy: &str, grammar: &str) -> Verdict {
    let m = mask(src, grammar, policy, &[]);
    validate_output(src, &m, Some(&out(&m)), policy, grammar, &[])
}

fn v(src: &str, out: impl Fn(&Masked) -> String) -> Verdict {
    v_in(src, out, PRESERVE, "rpgmaker")
}

fn said(text: &'static str) -> impl Fn(&Masked) -> String {
    move |_| text.to_string()
}

fn empty(list: Vec<String>) -> bool {
    list.is_empty()
}

#[test]
fn controls_are_masked_and_restored() {
    let src = r"\C[4]ユーキ\C[0]は%1を手に入れた！\I[12]";
    let m = mask(src, "rpgmaker", PRESERVE, &[]);
    assert_eq!(m.tokens, [r"\C[4]", r"\C[0]", "%1", r"\I[12]"]);
    let r = validate_output(src, &m, Some("⟦0⟧Yuki⟦1⟧ obtained ⟦2⟧! ⟦3⟧"), PRESERVE, "rpgmaker", &[]);
    assert!(r.ok);
    assert_eq!(r.text, r"\C[4]Yuki\C[0] obtained %1! \I[12]");
}

#[test]
fn nested_control_code_is_one_token() {
    assert_eq!(mask(r"\F2[\V[14]]こんにちは", "rpgmaker", PRESERVE, &[]).tokens, [r"\F2[\V[14]]"]);
}

#[test]
fn missing_or_duplicated_placeholder_rejected() {
    assert_eq!(v(r"\C[4]赤い\C[0]", said("Red")).text, r"\C[4]Red\C[0]"); // edge codes are never sent, re-attached
    assert!(!v(r"前\C[4]赤い\C[0]後", said("Before red after")).ok); // inner codes must come back
    assert!(!v(r"\C[4]赤い\C[0]", said("⟦0⟧Red⟦0⟧⟦1⟧")).ok);
    assert!(v(r"\C[4]赤い\C[0]", said("⟦0⟧Red")).reason.contains("placeholder"));
}

#[test]
fn code_copied_literally_is_not_doubled() {
    assert_eq!(v("%1は不意をつかれた！", said("%1 was caught off guard!")).text, "%1 was caught off guard!");
    assert_eq!(v("%1 の%2を獲得！", said("Obtained %1 %2!")).text, "Obtained %1 %2!");
    assert_eq!(v("%1にダメージを与えられない！", said("Can't damage %1!")).text, "Can't damage %1!");
    // the model sees %1 now; leaving it out is refused (the line is asked again), never glued back as "%1fled!"
    assert!(!v("%1は逃げ出した！", said("fled!")).ok);
}

#[test]
fn escaped_newline_is_not_parsed_as_a_code_in_english() {
    // "\n" followed by English must not become an invented "\nCan" control code
    let src = r"行ける？\n本当に？";
    let r = v(src, |m| m.text.replace("行ける？", "Can we go?").replace("本当に？", "Can we really?"));
    assert!(r.ok, "{}", r.reason);
    assert!(empty(check_final(src, &r.text, "rpgmaker", PRESERVE, &[])));
}

#[test]
fn bare_lowercase_code_followed_by_english() {
    let src = r"\acこんにちは";
    let r = v(src, |m| m.text.replace("こんにちは", "The hello"));
    assert!(r.ok);
    assert_eq!(r.text, r"\acThe hello");
    assert!(empty(check_final(src, &r.text, "rpgmaker", PRESERVE, &[])));
}

#[test]
fn line_break_policies() {
    let src = "一行目\n二行目";
    assert!(v(src, |m| m.text.replace("一行目", "Line one").replace("二行目", "Line two")).ok);
    let joined = v(src, said("Line one Line two")); // a dropped break is put back
    assert!(joined.ok);
    assert_eq!(joined.text.matches('\n').count(), 1);
    assert!(!v_in(src, said("Line one Line two"), PRESERVE, "tyrano").ok); // where breaks mean more, refused
    assert!(v_in(src, said("Line one and two"), REFLOW, "rpgmaker").ok);
    assert!(!v_in("選択肢", said("Choice\nsplit"), SINGLE, "rpgmaker").ok);
}

#[test]
fn trailing_ideographic_space_restored() {
    let r = v("はい　", said("Yes "));
    assert!(r.ok);
    assert_eq!(r.text, "Yes　");
}

#[test]
fn refusal_is_contextual() {
    assert!(!v("殺してやる", said("I'm sorry, but I can't help with that.")).ok);
    assert!(v("ごめん、無理だよ", said("Sorry, I can't do that.")).ok); // ordinary dialogue
}

#[test]
fn unchanged_or_partial_japanese_rejected() {
    assert!(!v("こんにちは", said("こんにちは")).ok);
    assert!(!v("こんにちは世界", said("Hello 世界")).ok);
}

#[test]
fn quoted_word_being_talked_about_may_stay() {
    let src = "漢字の検定試験。\n“嬋娟”という漢字は読める？";
    let out = "A kanji proficiency test.\nCan you read the kanji \"嬋娟\"?";
    let r = v(src, |m| {
        m.text
            .replace("漢字の検定試験。", "A kanji proficiency test.")
            .replace("“嬋娟”という漢字は読める？", "Can you read the kanji \"嬋娟\"?")
    });
    assert!(r.ok, "{}", r.reason);
    assert!(empty(check_final(src, out, "generic", PRESERVE, &[])));
    assert_eq!(check_final(src, &format!("{out} 難しい"), "generic", PRESERVE, &[]), ["Japanese prose remains"]);
    assert!(!v("「はい」", said("「はい」")).ok); // the quote is the whole line: still to translate
    assert_eq!(check_final("「はい」", "\"はい\"", "generic", PRESERVE, &[]), ["Japanese prose remains"]);
}

#[test]
fn url_with_japanese_path_kept_and_not_counted_as_japanese() {
    let src = "詳しくは https://example.com/サポート を見てください";
    let r =
        v_in(src, |m| m.text.replace("詳しくは", "For details see").replace("を見てください", "."), PRESERVE, "plain");
    assert!(r.ok, "{}", r.reason);
    assert!(r.text.contains("https://example.com/サポート"));
}

#[test]
fn decorative_punctuation_is_not_language() {
    assert!(!has_japanese("・Lewdness Level: 3 ♥「」…"));
    assert!(has_japanese("ｱｲｳ")); // half-width kana counts
    assert!(!has_japanese_prose("(ﾟДﾟ)", "rpgmaker", &[])); // decorative kana emoticon
}

#[test]
fn quoted_argument_keeps_its_quotes_even_if_model_drops_them() {
    // seen live: "「一限目～呪術防衛術～」でマリアを探す。" lost its outer quotes in the model output
    let src = "\"「一限目」でマリアを探す。\"";
    let m = mask(src, "rpgmaker", SINGLE, &[]);
    assert_eq!(m.wrap, "\"");
    assert!(!m.text.starts_with('"'));
    let r = validate_output(src, &m, Some("Find Maria in “First Period”."), SINGLE, "rpgmaker", &[]);
    assert!(r.ok);
    assert_eq!(r.text, "\"Find Maria in “First Period”.\"");
    let r = validate_output(src, &m, Some("Find \"Maria\""), SINGLE, "rpgmaker", &[]); // inner ASCII quotes would break it
    assert!(r.ok);
    assert_eq!(r.text, "\"Find “Maria”\"");
}

#[test]
fn japanese_punctuation_is_normalized_in_output() {
    let src = r"「\N[1]、行くよ！」";
    let m = mask(src, "rpgmaker", REFLOW, &[]);
    let r = validate_output(src, &m, Some("「⟦0⟧、let's go！」"), REFLOW, "rpgmaker", &[]);
    assert!(r.ok);
    assert_eq!(r.text, r#""\N[1], let's go!""#);
}

#[test]
fn check_final_counts_codes_literally() {
    assert_eq!(
        check_final(r"\C[2]名前\C[0]", r"\C[2]Name", "rpgmaker", SINGLE, &[]),
        [r"control code '\\C[0]' count 1→0"]
    );
    assert!(empty(check_final("%1のダメージ", "%1 damage", "rpgmaker", SINGLE, &[])));
}

#[test]
fn source_language_title_and_box_helpers() {
    assert_eq!(detect_source_language(vec!["真白立绘操作，要操作多少时间？"; 30]), "Chinese");
    assert_eq!(detect_source_language(vec!["これはテストです。"; 30]), "Japanese");
    assert_eq!(detect_source_language(vec!["短い"]), "Japanese"); // too little text: keep the default
    assert_eq!(clean_title("SampleQuest\u{3000}（TAB：隐藏UI\u{3000}Ctrl：跳过）"), "SampleQuest");
    assert_eq!(clean_title("魔法学園の物語 ～見聞録～"), "魔法学園の物語 ～見聞録～");
    assert_eq!(clean_title("（TAB：x）"), "（TAB：x）"); // never blank out a whole title
    assert_eq!(normalize_punctuation("Hello，world；ok"), "Hello, world; ok");
    assert!(system_prompt("English", "", &[], "", "Chinese").contains("translate Chinese video game text"));
    let clamp = |b: serde_json::Value| crate::pictures::picture::clamp_box(Some(&b), 411, 224).unwrap();
    assert_eq!(clamp(serde_json::json!([-1, 1, 248, 128])), [0, 1, 248, 128]);
    assert!(clamp(serde_json::json!([500, 0, 600, 10]))[0] >= 411); // wholly outside → empty box
}

#[test]
fn clean_title_key_hint_segments() {
    let raw = "【製品版：放課後の一日】\u{3000}Shift+矢印キー:ダッシュ\u{3000}Zキー:調べる,決定\u{3000}Xキー:メニュー,キャンセル\
               \u{3000}Tabキー:会話中メッセージ非表示\u{3000}Ctrl:押してる間メッセージ高速化";
    assert_eq!(clean_title(raw), "放課後の一日");
    assert_eq!(clean_title("勇者×英雄"), "勇者×英雄");
    assert_eq!(clean_title("Re:ゼロ"), "Re:ゼロ");
    assert_eq!(clean_title("勇者　魔王"), "勇者 魔王");
}

#[test]
fn edge_codes_are_not_sent_and_are_restored() {
    let src = "\\N[3]\n「いいけど、何の用？」\\F[\\v[15]]";
    let m = mask(src, "rpgmaker", REFLOW, &[]);
    assert_eq!(m.text, "「いいけど、何の用？」"); // the model sees prose only
    let r = validate_output(src, &m, Some("\"Sure, what do you want?\""), REFLOW, "rpgmaker", &[]);
    assert!(r.ok);
    assert_eq!(r.text, "\\N[3]\n\"Sure, what do you want?\"\\F[\\v[15]]");
    let inner = mask(r"前\C[2]後", "rpgmaker", REFLOW, &[]); // inner codes are still sent
    assert_eq!(inner.text, "前⟦0⟧後");
    assert!(inner.head.is_empty() && inner.tail.is_empty());
    assert_eq!(mask(r"\N[1]", "rpgmaker", REFLOW, &[]).text, "⟦0⟧"); // nothing but a code: unchanged
    assert_eq!(mask("一行目\n二行目", "rpgmaker", PRESERVE, &[]).text, "一行目⟦0⟧二行目"); // inner line breaks stay placeholders
}

#[test]
fn a_code_that_shows_a_word_is_sent_even_at_the_edge() {
    // the battle log's actor name: the model must place it ("⟦0⟧ took ⟦1⟧ damage!"), not get "は⟦1⟧…" and a glued %1
    let m = mask("%1は %2 のダメージを受けた！", "rpgmaker", PRESERVE, &[]);
    assert_eq!(m.text, "⟦0⟧は ⟦1⟧ のダメージを受けた！");
    assert!(m.head.is_empty());
    let r =
        validate_output("%1は %2 のダメージを受けた！", &m, Some("⟦0⟧ took ⟦1⟧ damage!"), PRESERVE, "rpgmaker", &[]);
    assert!(r.ok, "{}", r.reason);
    assert_eq!(r.text, "%1 took %2 damage!");
    // a speaker's name right before the line, and a number at the end, stay in the text too
    assert_eq!(mask("\\N[1]「行くぞ！」", "rpgmaker", REFLOW, &[]).text, "⟦0⟧「行くぞ！」");
    assert_eq!(mask("残り\\V[3]", "rpgmaker", REFLOW, &[]).text, "残り⟦0⟧");
    // a colour code before them is still not sent; a face code's own \\v[..] shows nothing
    let c = mask("\\C[2]\\N[1]「よし」", "rpgmaker", REFLOW, &[]);
    assert_eq!((c.head.as_str(), c.text.as_str()), ("", "⟦0⟧「よし」")); // side-by-side codes are one placeholder
    assert!(shows_text("\\N[1]") && shows_text("%1") && shows_text("\\C[2]\\N[1]"));
    assert!(!shows_text("\\F[\\v[15]]") && !shows_text("\\C[2]") && !shows_text("\\."));
}

const PAUSES: &str = r"\SE[14]「い、\.いえ……\.\.\.\SE[2]気にしないでください。\.\.\SE[20-nb]いつも」";

#[test]
fn codes_side_by_side_are_one_placeholder() {
    let m = mask(PAUSES, "rpgmaker", PRESERVE, &[]);
    assert_eq!(m.tokens, [r"\SE[14]", r"\.", r"\.\.\.\SE[2]", r"\.\.\SE[20-nb]"]);
    assert_eq!(m.text, "「い、⟦1⟧いえ……⟦2⟧気にしないでください。⟦3⟧いつも」");
}

#[test]
fn dropped_pause_and_sound_codes_are_put_back_in_order() {
    let r = v(PAUSES, said("\"N-no, not at all... Please don't worry about it. ⟦2⟧You always do.\""));
    assert!(r.ok, "{}", r.reason);
    assert_eq!(
        r.text,
        concat!(
            r#"\SE[14]"N-no,\. not at all... Please don't worry about it. \.\.\.\SE[2]You\.\.\SE[20-nb] "#,
            r#"always do.""#
        )
    );
    // a dropped name, value or colour code is never guessed: only the model knows where it goes
    assert!(!v(r"前\N[1]は\C[2]赤い\C[0]後", said("Before ⟦0⟧ is red⟦2⟧ after")).ok);
    assert_eq!(v(r"あ\.い\V[3]う", said("A I⟦1⟧ U")).text, r"A\. I\V[3] U"); // the pause alone is put back
}

#[test]
fn dropped_line_break_in_a_message_is_put_back() {
    let src = "「赤光の霊峰」二層の魔物を\n丸焼きにしたら美味そうじゃないか！？\nあ、石化には気をつけろよ";
    let r = v(
        src,
        said("Wouldn't the monster on the second floor taste great roasted whole?!⟦1⟧Oh, watch out for petrification."),
    );
    assert!(r.ok, "{}", r.reason);
    assert_eq!(r.text.matches('\n').count(), 2);
    assert!(r.text.ends_with("whole?!\nOh, watch out for petrification."));
    let extra = v("一行目\n二行目", said("Line one⟦0⟧Line\ntwo")); // a literal extra break becomes a space
    assert!(extra.ok);
    assert_eq!(extra.text, "Line one\nLine two");
}

#[test]
fn written_out_line_break_dropped_by_the_model_is_put_back() {
    // a talk table's "\\n" is the plugin's line break; models often join the lines and drop it
    let src = "ここからシロップが\\n作れるんですね！\u{3000}\\nはわぁ～……！";
    let m = mask(src, "rpgmaker", PRESERVE, &[]);
    let r = validate_output(src, &m, Some("So we can make syrup from here! Wow...!"), PRESERVE, "rpgmaker", &[]);
    assert!(r.ok, "{}", r.reason);
    assert_eq!(r.text.matches("\\n").count(), 2);
    assert!(!r.text.contains("  "));
    let src = "マスターさんと\\nおでかけ";
    let m = mask(src, "rpgmaker", PRESERVE, &[]);
    let r = validate_output(src, &m, Some("An outing\nwith Master"), PRESERVE, "rpgmaker", &[]);
    assert!(r.ok, "{}", r.reason);
    assert_eq!(r.text, "An outing\\nwith Master"); // its own line break marks the place
}

#[test]
fn dropped_colour_codes_come_back_only_when_lenient() {
    let src = r"\n[1]
「こんな事件が起きると、\c[18]嫌なこと\c[0]が起こりそう」";
    let m = mask(src, "rpgmaker", PRESERVE, &[]);
    let en = "⟦0⟧\n\"If this happens, something bad seems likely\"";
    let strict = validate_output(src, &m, Some(en), PRESERVE, "rpgmaker", &[]);
    assert!(!strict.ok && strict.reason.contains("placeholder"));
    let lenient = crate::text::masking::validate_output_lenient(src, &m, Some(en), PRESERVE, "rpgmaker", &[]);
    assert!(lenient.ok, "{}", lenient.reason);
    assert!(lenient.text.contains(r"\c[18]") && lenient.text.contains(r"\c[0]"), "{}", lenient.text);
}

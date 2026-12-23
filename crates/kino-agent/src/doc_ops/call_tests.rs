//! Tests of `doc_ops` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

#[tokio::test]
async fn edit_set_font_sets_text_layers_and_notes_the_rest() {
    let ws = TempWorkspace::new("set-font");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Fonts").await;
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_text", "name": "Headline", "text": "Hello" },
            { "op": "add_rect", "name": "Box", "width": 100, "height": 100 }
        ] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let set = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "set_font", "layers": ["Headline", "Box"], "family": "Montserrat", "weight": 700 }
        ] }),
    )
    .await;
    assert!(set.ok, "{}", set.text);
    assert!(set.text.contains("skipped Box"), "{}", set.text);
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let headline = &doc.scenes[0].layers[0];
    assert_eq!(headline.font_family, "Montserrat");
    assert_eq!(headline.font_weight, 700.0);
    // Only shapes: refused, nothing saved.
    let none = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "set_font", "layers": ["Box"], "family": "Inter" }
        ] }),
    )
    .await;
    assert!(!none.ok);
    assert!(none.text.contains("text layers"), "{}", none.text);

    // A family of kino's font catalog this app lacks: its commit-pinned face is fetched from
    // the (stub) font host, checked against its SHA-256, kept under <data>/fonts/faces with the
    // original's face record, and set as the layer's fontSource; a face that does not match its
    // checksum refuses the op.
    let ws = TempWorkspace::new("catalog-font");
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/Inter-400.ttf"
    ))
    .expect("test font");
    let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&font));
    let commit = "e1ba5d9a00000000000000000000000000000000";
    let row = |id: &str, family: &str, sha: &str| {
        json!({ "id": id, "family": family, "version": "1.0.0", "source": "https://github.com/o/r",
            "commit": commit, "category": "sans-serif",
            "license": { "type": "OFL-1.1", "text": "SIL Open Font License 1.1" },
            "faces": [{ "weight": 400, "style": "normal", "file": format!("{id}.ttf"), "bytes": font.len(), "sha256": sha }] })
    };
    let assets = ws.dir.join("repo/assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(
        assets.join("foundry-fonts.json"),
        serde_json::to_vec(&json!({ "version": 1, "families": [
            row("testface", "Testface", &sha),
            row("badface", "Badface", &"0".repeat(64)),
        ] }))
        .unwrap(),
    )
    .unwrap();
    let url = |id: &str| format!("https://raw.githubusercontent.com/o/r/{commit}/{id}.ttf");
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(
        [
            (url("testface"), font.clone()),
            (url("badface"), font.clone()),
        ]
        .into_iter()
        .collect(),
    );
    let mut cfg = ServiceConfig::new(&ws.dir);
    cfg.repo_root = Some(ws.dir.join("repo"));
    let svc = AgentService::open(cfg).expect("open AgentService");
    let pid = create_sample_project(&svc, "Catalog").await;
    let set = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_text", "name": "Headline", "text": "Hello" },
            { "op": "set_font", "layers": ["Headline"], "family": "testface", "weight": 700 }
        ] }),
    )
    .await;
    assert!(set.ok, "{}", set.text);
    assert!(
        set.text
            .contains("Testface has no weight 700: set 400, its nearest"),
        "{}",
        set.text
    );
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let headline = &doc.scenes[0].layers[0];
    assert_eq!(
        (
            headline.font_family.as_str(),
            headline.font_source.as_str(),
            headline.font_weight
        ),
        (
            "Testface",
            "/api/fonts/fs-testface--1.0.0--400-normal.ttf",
            400.0
        )
    );
    let faces = ws.dir.join("fonts/faces");
    assert!(faces.join(format!("{sha}.ttf")).is_file());
    let mut fonts = kino_text::FontRegistry::with_bundled();
    crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &doc);
    assert!(
        fonts
            .entries()
            .iter()
            .any(|e| e.id == "testface/1.0.0/400/normal/latin"),
        "the kept face is drawn"
    );
    // Kept: no second fetch (the host is gone).
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
    let again = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Headline"], "family": "Testface" }] }),
    )
    .await;
    assert!(again.ok, "{}", again.text);
    // A weight the catalog lacks, named on the layer: the receipt says the face drawn now and
    // the one call that loads the nearest.
    let heavy =
        json!({ "op": "update_layer", "layer": "Headline", "properties": { "fontWeight": 700 } });
    let heavy = edit_call(&svc, json!({ "project": pid, "ops": [heavy] })).await;
    assert!(
        heavy.text.contains("asks Testface 700, not loaded: drawn in Testface 400 now (Testface loaded here: 400); kino's font catalog has Testface 400: set_font {layers:[")
            && heavy.text.contains("], family:\"Testface\", weight:400} loads the nearest"),
        "{}",
        heavy.text
    );
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() =
        Some([(url("badface"), font.clone())].into_iter().collect());
    let bad = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Headline"], "family": "Badface" }] }),
    )
    .await;
    assert!(
        !bad.ok
            && bad
                .text
                .contains("Font download did not match the catalog's checksum."),
        "{}",
        bad.text
    );

    // A Google family of the Fontsource list: the list, the family's detail and the face
    // files of the subsets the layer's text uses are fetched once from the (stub) hosts and
    // kept; with no weight asked, the fetched nearest weight is written to the layer.
    let other = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/Inter-500.ttf"
    ))
    .expect("test font");
    let jsdelivr = "https://cdn.jsdelivr.net/fontsource/fonts/stub-sans@5.0.1";
    let stub_host: std::collections::HashMap<String, Vec<u8>> =
        [
            (
                crate::fontsource::CATALOG_URL.to_string(),
                serde_json::to_vec(&json!([{ "id": "stub-sans", "family": "Stub Sans", "type": "google",
                    "subsets": ["latin", "cyrillic"], "weights": [400], "styles": ["normal"],
                    "defSubset": "latin", "category": "sans-serif", "license": "OFL-1.1" }]))
                .unwrap(),
            ),
            (
                "https://api.fontsource.org/v1/fonts/stub-sans".to_string(),
                serde_json::to_vec(&json!({ "id": "stub-sans", "family": "Stub Sans", "type": "google",
                    "subsets": ["latin", "cyrillic"], "weights": [400], "styles": ["normal"],
                    "defSubset": "latin", "npmVersion": "5.0.1", "license": { "type": "OFL-1.1", "url": "https://x" },
                    "variants": { "400": { "normal": { "latin": {}, "cyrillic": {} } } },
                    "unicodeRange": { "latin": "U+0000-00FF", "cyrillic": "U+0400-04FF" } }))
                .unwrap(),
            ),
            (format!("{jsdelivr}/latin-400-normal.ttf"), font.clone()),
            (format!("{jsdelivr}/cyrillic-400-normal.ttf"), other.clone()),
        ]
        .into_iter()
        .collect();
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(stub_host);
    // A sketch loads the faces it names before it is drawn, and says which it could not.
    {
        let ws = TempWorkspace::new("sketch-font");
        let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
        let pid = create_sample_project(&svc, "Sketch").await;
        let kept = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let state = svc.agent_state().read(&pid).await.unwrap();
        let mut sketches = Vec::new();
        for family in ["Stub Sans", "Nofont"] {
            let op = json!({ "op": "add_layer", "layerType": "text", "name": "Idea",
            "properties": { "text": "Hi", "fontFamily": family } });
            let scene = &kept.scenes[0].id;
            let made = crate::try_clips::document_with(&svc, &kept, &state, scene, &[op]).await;
            sketches.push(made.expect("a sketch"));
        }
        let idea = sketches[0].scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Idea");
        assert_eq!(
            idea.map(|l| l.font_source.as_str()),
            Some("/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf")
        );
        assert_eq!(
            crate::face_at_call::missing_line(&svc, &kept, sketches.iter()).as_deref(),
            Some("Fonts that could not be loaded: Nofont 400 (drawn in Inter 400).")
        );
    }
    // Captions measure their words in a catalog font before any layer names it.
    {
        let ws = TempWorkspace::new("caption-font");
        let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
        let pid = create_sample_project(&svc, "Captions").await;
        let captions = json!({ "op": "move", "name": "caption-words", "at": 0, "fontFamily": "Stub Sans",
            "words": [{ "text": "Hi", "at": 0.2, "end": 0.9 }] });
        let made = edit_call(&svc, json!({ "project": pid, "ops": [captions] })).await;
        assert!(made.ok, "{}", made.text);
    }
    // A layer naming a catalog face at a weight it has: the face is fetched and set at once.
    let named = json!({ "op": "add_layer", "layerType": "text", "name": "Sub",
        "properties": { "text": "Hi", "fontFamily": "Stub Sans" } });
    let named = edit_call(&svc, json!({ "project": pid, "ops": [named] })).await;
    assert!(
        named.text.contains(
            "Stub Sans 400 loaded from kino's font catalog (it drew in Inter 400 until now)"
        ),
        "{}",
        named.text
    );
    let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
    let sub = doc.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Sub");
    assert_eq!(
        sub.map(|l| l.font_source.as_str()),
        Some("/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf")
    );
    let google = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "text", "name": "Title",
              "properties": { "text": "\u{41f}\u{440}\u{438} Hi", "fontWeight": 700 } },
            { "op": "set_font", "layers": ["Title"], "family": "stub sans" }
        ] }),
    )
    .await;
    assert!(google.ok, "{}", google.text);
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let title = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Title")
        .unwrap();
    assert_eq!(
        (
            title.font_family.as_str(),
            title.font_source.as_str(),
            title.font_weight
        ),
        (
            "Stub Sans",
            "/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf",
            400.0
        )
    );
    let other_sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&other));
    assert!(
        faces.join(format!("{other_sha}.ttf")).is_file(),
        "the cyrillic subset is kept"
    );
    assert!(ws.dir.join("fonts/catalog.json").is_file());
    assert!(ws.dir.join("fonts/details/stub-sans--5.0.1.json").is_file());
    // Kept: the hosts are gone and the same face is set again; a name neither here nor in
    // the catalog is refused, and a class word is named as one.
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
    let again = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Title"], "family": "Stub Sans" }] }),
    )
    .await;
    assert!(again.ok, "{}", again.text);
    for (name, said) in [
        (
            "Nofont",
            "Font \u{201c}Nofont\u{201d} is unavailable. Connect to download it",
        ),
        ("condensed", "is a kind of font, not a family name"),
    ] {
        let refused = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Title"], "family": name }] }),
        )
        .await;
        assert!(
            !refused.ok && refused.text.contains(said),
            "{}",
            refused.text
        );
    }

    // Text no face here draws (Thai in Inter) fetches its Noto family's subsets from the
    // (stub) hosts at its weight nearest 400, and renders register the kept face.
    let ws = TempWorkspace::new("glyph-fallback");
    let thai = "https://cdn.jsdelivr.net/fontsource/fonts/noto-sans-thai@2.0.0";
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(
        [
            (
                crate::fontsource::CATALOG_URL.to_string(),
                serde_json::to_vec(&json!([{ "id": "noto-sans-thai", "family": "Noto Sans Thai", "type": "google",
                    "subsets": ["latin", "thai"], "weights": [100, 400, 900], "styles": ["normal"],
                    "defSubset": "latin", "category": "sans-serif", "license": "OFL-1.1" }]))
                .unwrap(),
            ),
            (
                "https://api.fontsource.org/v1/fonts/noto-sans-thai".to_string(),
                serde_json::to_vec(&json!({ "id": "noto-sans-thai", "family": "Noto Sans Thai", "type": "google",
                    "subsets": ["latin", "thai"], "weights": [100, 400, 900], "styles": ["normal"],
                    "defSubset": "latin", "npmVersion": "2.0.0", "license": { "type": "OFL-1.1", "url": "https://x" },
                    "variants": { "400": { "normal": { "latin": {}, "thai": {} } } },
                    "unicodeRange": { "latin": "U+0000-00FF", "thai": "U+0E00-0E7F" } }))
                .unwrap(),
            ),
            (format!("{thai}/latin-400-normal.ttf"), font.clone()),
            (format!("{thai}/thai-400-normal.ttf"), other.clone()),
        ]
        .into_iter()
        .collect(),
    );
    let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
    let pid = create_sample_project(&svc, "Fallback").await;
    let sawasdee = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Hello",
            "properties": { "text": "Hi \u{e2a}\u{e27}\u{e31}\u{e2a}" } }] }),
    )
    .await;
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
    assert!(sawasdee.ok, "{}", sawasdee.text);
    assert!(
        ws.dir
            .join("fonts/faces")
            .join(format!("{other_sha}.ttf"))
            .is_file(),
        "the thai subset is kept"
    );
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let mut fonts = kino_text::FontRegistry::with_bundled();
    crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &doc);
    assert!(
        fonts
            .entries()
            .iter()
            .any(|e| e.id == "noto-sans-thai/2.0.0/400/normal/thai"),
        "{:?}",
        fonts.entries().iter().map(|e| &e.id).collect::<Vec<_>>()
    );

    // A catalog face that lacks a character of the text ("∞") is set anyway, with only that
    // character drawn in the first font whose glyphs have it (`missingCharactersHelp`): Noto
    // Sans Symbols 2 lists "∞" in its range and its (stub) file has none, so it is fetched and
    // left out. A character no font has refuses the op with the original's sentence.
    let ws = TempWorkspace::new("missing-characters");
    let hebrew = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/test-fixtures/fonts/noto-sans-hebrew-400-normal.ttf"
    ))
    .expect("test font");
    // A repository font whose glyphs have "∞" (the bundled faces have none).
    let infinity = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kino-ui/fonts/PlusJakartaSans-Bold.ttf"
    ))
    .expect("test font");
    let family = |id: &str, name: &str, category: &str, ranges: Value| {
        let subsets: Vec<String> = ranges.as_object().unwrap().keys().cloned().collect();
        let first = subsets[0].clone();
        let row = json!({ "id": id, "family": name, "type": "google", "subsets": subsets,
            "weights": [400], "styles": ["normal"], "defSubset": first, "category": category,
            "license": "OFL-1.1" });
        let mut detail = row.clone();
        detail["npmVersion"] = json!("1.0.0");
        detail["license"] = json!({ "type": "OFL-1.1", "url": "https://x" });
        detail["variants"] = json!({ "400": { "normal": subsets.iter().map(|s| (s.clone(), json!({}))).collect::<serde_json::Map<_, _>>() } });
        detail["unicodeRange"] = ranges;
        (row, detail)
    };
    let fams = [
        family(
            "stub-display",
            "Stub Display",
            "display",
            json!({ "latin": "U+0000-00FF" }),
        ),
        family(
            "noto-sans-symbols-2",
            "Noto Sans Symbols 2",
            "sans-serif",
            json!({ "symbols": "U+2200-22FF" }),
        ),
        family(
            "roboto",
            "Roboto",
            "sans-serif",
            json!({ "latin": "U+0000-00FF", "math": "U+2200-22FF" }),
        ),
    ];
    let cdn = |id: &str, subset: &str| {
        format!("https://cdn.jsdelivr.net/fontsource/fonts/{id}@1.0.0/{subset}-400-normal.ttf")
    };
    let mut host: std::collections::HashMap<String, Vec<u8>> = [
        (
            crate::fontsource::CATALOG_URL.to_string(),
            serde_json::to_vec(&fams.iter().map(|f| f.0.clone()).collect::<Vec<_>>()).unwrap(),
        ),
        (cdn("stub-display", "latin"), other.clone()),
        (cdn("noto-sans-symbols-2", "symbols"), hebrew),
        (cdn("roboto", "latin"), font.clone()),
        (cdn("roboto", "math"), infinity),
    ]
    .into_iter()
    .collect();
    for (row, detail) in &fams {
        host.insert(
            format!(
                "https://api.fontsource.org/v1/fonts/{}",
                row["id"].as_str().unwrap()
            ),
            serde_json::to_vec(detail).unwrap(),
        );
    }
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(host);
    let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
    let pid = create_sample_project(&svc, "Glyphs").await;
    let glow = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_text", "name": "Title", "text": "GLOW +\u{221e}" },
            { "op": "set_font", "layers": ["Title"], "family": "Stub Display" }
        ] }),
    )
    .await;
    assert!(
        glow.ok && glow.text.contains(
            "op 1 set_font set Stub Display. Stub Display does not include \"\u{221e}\". Fonts with it (glyphs checked): Roboto 400 (fontSource /api/fonts/fs-roboto--1.0.0--400-normal.ttf)"
        ) && glow.text.contains("Only those characters are drawn in the first font named (a textStyleRanges range on ")
            && !glow.text.contains("Noto Sans Symbols 2 400"),
        "{}",
        glow.text
    );
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let title = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Title")
        .unwrap();
    assert_eq!(
        (title.font_family.as_str(), title.font_source.as_str()),
        (
            "Stub Display",
            "/api/fonts/fs-stub-display--1.0.0--400-normal.ttf"
        )
    );
    assert_eq!(
        serde_json::to_value(&title.text_style_ranges).unwrap(),
        json!([{ "start": 6, "end": 7, "style": { "fontFamily": "Roboto",
            "fontSource": "/api/fonts/fs-roboto--1.0.0--400-normal.ttf", "fontWeight": 400.0 } }])
    );
    let refused = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_text", "name": "Mark", "text": "A\u{e000}" },
            { "op": "set_font", "layers": ["Mark"], "family": "Stub Display" }
        ] }),
    )
    .await;
    // library fonts with one character names the fonts whose glyphs have it (fontsLibraryText).
    let with = Box::pin(svc.call(
        ToolVerb::Library,
        json!({ "topic": "fonts", "search": "\u{221e}" }),
        CallerContext::for_channel("test"),
    ))
    .await
    .expect("fonts with");
    assert_eq!(
        with.text,
        "fonts with \"\u{221e}\" (glyphs checked): Roboto 400 /api/fonts/fs-roboto--1.0.0--400-normal.ttf\nTo draw only \"\u{221e}\" in one, give it a textStyleRanges range {start, end, style:{fontFamily, fontWeight, fontSource}} with update_layer; check's missing_glyphs fix is that op."
    );
    // Without its range, check warns missing_glyphs (the face here has no "∞") with the
    // fonts that have it, and fix:"auto" puts the range back (missingGlyphsHelp).
    let bare = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Title", "properties": { "textStyleRanges": [] } }
        ] }),
    )
    .await;
    assert!(bare.ok, "{}", bare.text);
    let check = |input: Value| {
        Box::pin(svc.call(ToolVerb::Check, input, CallerContext::for_channel("test")))
    };
    let warned = check(json!({ "project": pid, "rules": ["missing_glyphs"], "pixels": false }))
        .await
        .expect("check")
        .text;
    assert!(
        warned.contains(
            "has characters its font lacks (\"\u{221e}\"); they render as boxes. Roboto 400 (fontSource /api/fonts/fs-roboto--1.0.0--400-normal.ttf) has them (glyphs checked); the fix draws only those characters in Roboto 400. fix(auto): {\"op\":\"update_layer\""
        ),
        "{warned}"
    );
    let fixed = check(
        json!({ "project": pid, "rules": ["missing_glyphs"], "pixels": false,
        "fix": "auto" }),
    )
    .await
    .expect("check fix")
    .text;
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let title = doc.scenes[0].layers.iter().find(|l| l.name == "Title");
    assert_eq!(
        serde_json::to_value(title.map(|t| &t.text_style_ranges)).unwrap(),
        json!([{ "start": 6, "end": 7, "style": { "fontFamily": "Roboto",
            "fontSource": "/api/fonts/fs-roboto--1.0.0--400-normal.ttf", "fontWeight": 400.0 } }]),
        "{fixed}"
    );
    *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
    assert!(
        !refused.ok
            && refused.text.contains(
                "Stub Display does not include \"\u{e000}\". No installed font and no catalog font kino looked at has \"\u{e000}\". Change the text, or project import a font file that has it."
            ),
        "{}",
        refused.text
    );
}

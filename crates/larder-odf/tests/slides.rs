//! Presentations shown as slides (D-090).

use std::io::Write;

use larder_odf::Limits;
use larder_odf::MAX_HTML;
use larder_odf::OdfError;
use larder_odf::PictureLinks;
use larder_odf::SlideFormat;
use larder_odf::slides_html;

fn links() -> PictureLinks {
    PictureLinks {
        base: Some("/picture?part=".to_owned()),
        local: std::collections::HashMap::new(),
    }
}

fn html(bytes: &[u8], format: SlideFormat) -> String {
    slides_html(bytes, format, &Limits::default(), &links()).expect("the presentation reads")
}

/// What both LibreOffice files show, saved as `.odp` and as `.pptx`.
fn check_deck(html: &str, picture: &str) {
    for shown in [
        r#"aria-label="Slide 1 of 3""#,
        r#"<p style="text-align:center;"><span style="font-size:2.268cqw">Quarterly review</span></p>"#,
        "Plans for the year",
        r#"<span class="slide-bullet">•</span><span style="font-size:2.268cqw">Ship the </span><span style="font-size:2.268cqw"><strong>editor</strong></span>"#,
        r#"<p style="margin-left:1em;"><span class="slide-bullet">•</span><span style="font-size:2.268cqw">With tables</span>"#,
        "Café and 日本語",
        picture,
        r#"<table class="slide-table""#,
        "Paper",
        "3 / 3",
    ] {
        assert!(html.contains(shown), "{shown} is shown: {html}");
    }
    // Placed where the file puts it: 2 cm in on a 28 cm slide.
    assert!(html.contains("left:7.14"), "{html}");
}

#[test]
fn opendocument_presentations_show_their_slides() {
    check_deck(
        &html(
            include_bytes!("fixtures/libreoffice-deck.odp"),
            SlideFormat::OpenDocument,
        ),
        r#"<img class="slide-picture" src="/picture?part=Pictures/"#,
    );
}

#[test]
fn powerpoint_files_show_their_slides() {
    check_deck(
        &html(
            include_bytes!("fixtures/libreoffice-deck.pptx"),
            SlideFormat::PowerPoint,
        ),
        r#"<img class="slide-picture" src="/picture?part=Pictures/ppt/media/image1.png""#,
    );
    assert_eq!(
        larder_odf::office_picture_source("Pictures/ppt/media/image1.png").as_deref(),
        Some("ppt/media/image1.png"),
        "the picture endpoint finds it in the file"
    );
}

#[test]
fn file_names_say_the_format() {
    assert_eq!(
        SlideFormat::of_name("a.ODP"),
        Some(SlideFormat::OpenDocument)
    );
    assert_eq!(
        SlideFormat::of_name("a.otp"),
        Some(SlideFormat::OpenDocument)
    );
    assert_eq!(
        SlideFormat::of_name("a.pptx"),
        Some(SlideFormat::PowerPoint)
    );
    assert_eq!(SlideFormat::of_name("a.ppt"), None);
}

const P: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// A PowerPoint file: `slides` (each slide's `p:spTree` content and its
/// `show`), listed by `list` (relationship ids, `rId1` for the first),
/// with a layout whose tree is `layout`, and other `parts`.
fn pptx(slides: &[&str], list: &[&str], layout: &str, parts: &[(&str, &[u8])]) -> Vec<u8> {
    let rels = |inner: String| {
        format!(r#"<Relationships xmlns="{RELATIONSHIPS}">{inner}</Relationships>"#)
    };
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "_rels/.rels".to_owned(),
            rels(format!(r#"<Relationship Id="rId1" Type="{TYPES}/officeDocument" Target="ppt/presentation.xml"/>"#)).into_bytes(),
        ),
        (
            "ppt/presentation.xml".to_owned(),
            format!(
                r#"<p:presentation {P}><p:sldIdLst>{}</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#,
                list.iter()
                    .enumerate()
                    .map(|(index, id)| format!(r#"<p:sldId id="{}" r:id="{id}"/>"#, 256 + index))
                    .collect::<String>()
            )
            .into_bytes(),
        ),
        (
            "ppt/_rels/presentation.xml.rels".to_owned(),
            rels(
                (1..=slides.len())
                    .map(|index| format!(r#"<Relationship Id="rId{index}" Type="{TYPES}/slide" Target="slides/slide{index}.xml"/>"#))
                    .collect(),
            )
            .into_bytes(),
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml".to_owned(),
            format!(r#"<p:sldLayout {P}><p:cSld><p:spTree>{layout}</p:spTree></p:cSld></p:sldLayout>"#).into_bytes(),
        ),
    ];
    for (index, slide) in slides.iter().enumerate() {
        files.push((
            format!("ppt/slides/slide{}.xml", index + 1),
            slide.as_bytes().to_vec(),
        ));
        files.push((
            format!("ppt/slides/_rels/slide{}.xml.rels", index + 1),
            rels(format!(
                r#"<Relationship Id="rL" Type="{TYPES}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rP" Type="{TYPES}/image" Target="../media/one.png"/>"#
            ))
            .into_bytes(),
        ));
    }
    for (path, bytes) in parts {
        files.push(((*path).to_owned(), bytes.to_vec()));
    }
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in files {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .expect("an entry starts");
        writer.write_all(&bytes).expect("it is written");
    }
    writer.finish().expect("the zip ends").into_inner()
}

/// A slide whose shape tree holds `tree`, shown unless `show` is "0".
fn slide(tree: &str, show: &str) -> String {
    format!(r#"<p:sld {P} show="{show}"><p:cSld><p:spTree>{tree}</p:spTree></p:cSld></p:sld>"#)
}

/// A text shape: placeholder properties `placeholder`, an `a:xfrm`
/// (or none), and paragraphs `body`.
fn shape(placeholder: &str, frame: &str, body: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="s"/><p:cNvSpPr/><p:nvPr>{placeholder}</p:nvPr></p:nvSpPr><p:spPr>{frame}</p:spPr><p:txBody><a:bodyPr/>{body}</p:txBody></p:sp>"#
    )
}

/// An `a:xfrm` in EMU.
fn frame(x: u64, y: u64, cx: u64, cy: u64) -> String {
    format!(r#"<a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>"#)
}

/// The picture in the LibreOffice fixture.
fn png() -> Vec<u8> {
    larder_odf::Package::read_zip_entry(
        include_bytes!("fixtures/libreoffice-deck.pptx"),
        &Limits::default(),
        "ppt/media/image1.png",
    )
    .expect("the fixture reads")
    .expect("it has the picture")
}

#[test]
fn placeholders_take_their_place_from_the_layout() {
    // The slide's title has no place of its own: the layout's title is
    // at the top tenth of the slide, its body by its index.
    let layout = [
        shape(
            r#"<p:ph type="title"/>"#,
            &frame(0, 0, 12_192_000, 685_800),
            "<a:p/>",
        ),
        shape(
            r#"<p:ph idx="1"/>"#,
            &frame(0, 3_429_000, 6_096_000, 3_429_000),
            "<a:p/>",
        ),
    ]
    .concat();
    let tree = [
        shape(r#"<p:ph type="title"/>"#, "", "<a:p><a:r><a:t>Inherited</a:t></a:r></a:p>"),
        shape(
            r#"<p:ph idx="1"/>"#,
            "",
            r#"<a:p><a:r><a:t>Point</a:t></a:r></a:p><a:p><a:pPr><a:buNone/></a:pPr><a:r><a:t>No bullet</a:t></a:r></a:p><a:p><a:pPr lvl="1"><a:buChar char=""/></a:pPr><a:r><a:rPr sz="3200" b="1" i="1" u="sng"/><a:t>Deep</a:t></a:r></a:p>"#,
        ),
        // A shape with no place anywhere, and one of empty paragraphs.
        shape("", "", "<a:p><a:r><a:t>Nowhere</a:t></a:r></a:p>"),
        shape("", &frame(0, 0, 100, 100), "<a:p/><a:p><a:r><a:t> </a:t></a:r></a:p>"),
    ]
    .concat();
    let shown = html(
        &pptx(&[&slide(&tree, "1")], &["rId1"], &layout, &[]),
        SlideFormat::PowerPoint,
    );
    for part in [
        r#"<div class="slide-shape middle" style="left:0.000%;top:0.000%;width:100.000%;height:10.000%"><div class="slide-text" style="font-size:4.167cqw"><p>Inherited</p>"#,
        r#"style="left:0.000%;top:50.000%;width:50.000%;height:50.000%""#,
        r#"<p><span class="slide-bullet">•</span>Point</p><p>No bullet</p>"#,
        r#"<p style="margin-left:1em;"><span class="slide-bullet">•</span><span style="font-size:3.333cqw"><strong><em><u>Deep</u></em></strong></span></p>"#,
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains("Nowhere"), "{shown}");
    assert_eq!(shown.matches("slide-shape").count(), 2, "{shown}");
}

#[test]
fn groups_pictures_and_tables_are_placed() {
    let picture = png();
    let tree = format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="3" name="g"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="6096000" y="0"/><a:ext cx="6096000" cy="6858000"/><a:chOff x="0" y="0"/><a:chExt cx="12192000" cy="6858000"/></a:xfrm></p:grpSpPr>
            <p:pic><p:nvPicPr><p:cNvPr id="4" name="p" descr="A &lt;blue&gt; box"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rP"/></p:blipFill><p:spPr>{}</p:spPr></p:pic>
        </p:grpSp>
        <p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="5" name="t"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="6096000" cy="3429000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl>
            <a:tr><a:tc gridSpan="2"><a:txBody><a:bodyPr/><a:p><a:r><a:t>wide</a:t></a:r></a:p></a:txBody></a:tc><a:tc hMerge="1"><a:txBody><a:bodyPr/><a:p/></a:txBody></a:tc></a:tr>
            <a:tr><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>a</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>b</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        </a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        frame(0, 0, 12_192_000, 3_429_000)
    );
    let shown = html(
        &pptx(
            &[&slide(&tree, "1")],
            &["rId1"],
            "",
            &[("ppt/media/one.png", &picture)],
        ),
        SlideFormat::PowerPoint,
    );
    for part in [
        // The group halves its children's width, from the middle.
        r#"style="left:50.000%;top:0.000%;width:50.000%;height:50.000%"><img class="slide-picture" src="/picture?part=Pictures/ppt/media/one.png" alt="A &lt;blue&gt; box">"#,
        r#"<tr><td colspan="2"><p>wide</p></td></tr><tr><td><p>a</p></td><td><p>b</p></td></tr>"#,
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

#[test]
fn pictures_that_cannot_be_shown_are_marked() {
    let tree = format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="4" name="p" descr="Logo"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rP"/></p:blipFill><p:spPr>{}</p:spPr></p:pic>"#,
        frame(0, 0, 100, 100)
    );
    // An EMF, not a raster picture.
    let shown = html(
        &pptx(
            &[&slide(&tree, "1")],
            &["rId1"],
            "",
            &[("ppt/media/one.png", b"\x01\x00\x00\x00 EMF")],
        ),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains(r#"<div class="slide-picture-missing" role="img" aria-label="Logo"></div>"#),
        "{shown}"
    );
    assert!(!shown.contains("<img"), "{shown}");
}

#[test]
fn hidden_and_repeated_slides_are_left_out() {
    let text = |words: &str| {
        shape(
            "",
            &frame(0, 0, 100, 100),
            &format!("<a:p><a:r><a:t>{words}</a:t></a:r></a:p>"),
        )
    };
    let slides = [slide(&text("first"), "1"), slide(&text("hidden"), "0")];
    let slides: Vec<&str> = slides.iter().map(String::as_str).collect();
    let shown = html(
        &pptx(&slides, &["rId1", "rId2", "rId1", "rId9"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert_eq!(shown.matches("first").count(), 1, "{shown}");
    assert!(
        !shown.contains("hidden") && shown.contains("1 / 1"),
        "{shown}"
    );
}

#[test]
fn what_is_shown_is_escaped() {
    let tree = shape(
        "",
        &frame(0, 0, 100, 100),
        r#"<a:p><a:pPr algn="&quot;;background:red"/><a:r><a:t>&lt;script&gt;alert(1)&lt;/script&gt;</a:t></a:r></a:p>"#,
    );
    let shown = html(
        &pptx(&[&slide(&tree, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{shown}"
    );
    assert!(
        !shown.contains("<script") && !shown.contains("background:red"),
        "{shown}"
    );
}

#[test]
fn many_slides_and_shapes_stop_at_the_limits() {
    let text = shape(
        "",
        &frame(0, 0, 100, 100),
        "<a:p><a:r><a:t>x</a:t></a:r></a:p>",
    );
    let many = slide(&text.repeat(1_000), "1");
    let slides: Vec<&str> = std::iter::repeat_n(many.as_str(), 25).collect();
    let list: Vec<String> = (1..=310).map(|index| format!("rId{index}")).collect();
    let list: Vec<&str> = list.iter().map(String::as_str).collect();
    let started = std::time::Instant::now();
    let shown = html(
        &pptx(&slides, &list[..25], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert!(
        shown.contains("Some of the slides' content isn't shown"),
        "shapes cut"
    );
    assert!(shown.len() <= MAX_HTML + 65_536, "{} bytes", shown.len());
    let few = slide(&text, "1");
    let slides: Vec<&str> = std::iter::repeat_n(few.as_str(), 310).collect();
    let shown = html(&pptx(&slides, &list, "", &[]), SlideFormat::PowerPoint);
    assert!(
        shown.contains("Only the first 300 slides are shown"),
        "slides cut"
    );
    assert!(shown.contains("300 / 300") && !shown.contains("301 /"));
}

#[test]
fn deep_groups_and_long_text_stop() {
    let deep = format!(
        "{}{}{}",
        "<p:grpSp><p:grpSpPr/>".repeat(100),
        shape(
            "",
            &frame(0, 0, 100, 100),
            "<a:p><a:r><a:t>deep</a:t></a:r></a:p>"
        ),
        "</p:grpSp>".repeat(100)
    );
    let shown = html(
        &pptx(&[&slide(&deep, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(!shown.contains("deep"), "past the nesting limit: {shown}");
    assert!(
        shown.contains("Some of the slides' content isn't shown"),
        "the cut is noted: {shown}"
    );
    let long = shape(
        "",
        &frame(0, 0, 100, 100),
        &format!("<a:p><a:r><a:t>{}</a:t></a:r></a:p>", "y".repeat(100_000)).repeat(20),
    );
    let shown = html(
        &pptx(&[&slide(&long, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.len() < 21_000,
        "a shape's text is cut: {} bytes",
        shown.len()
    );
}

#[test]
fn what_is_not_a_presentation_is_refused() {
    let limits = Limits::default();
    let links = links();
    assert!(matches!(
        slides_html(b"not a zip", SlideFormat::PowerPoint, &limits, &links),
        Err(OdfError::Zip(_))
    ));
    assert!(matches!(
        slides_html(
            include_bytes!("fixtures/libreoffice-text.odt"),
            SlideFormat::OpenDocument,
            &limits,
            &links
        ),
        Err(OdfError::MissingPart(_))
    ));
    assert!(matches!(
        slides_html(
            include_bytes!("fixtures/libreoffice-text.docx"),
            SlideFormat::PowerPoint,
            &limits,
            &links
        ),
        Err(OdfError::MissingPart(_))
    ));
}

#[test]
fn opendocument_hidden_slides_and_outline_levels() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0">
        <office:automatic-styles><style:style style:name="dp2" style:family="drawing-page"><style:drawing-page-properties presentation:visibility="hidden"/></style:style></office:automatic-styles>
        <office:body><office:presentation>
        <draw:page draw:name="a"><draw:frame presentation:class="outline" svg:x="0cm" svg:y="0cm" svg:width="28cm" svg:height="15.75cm"><draw:text-box>
            <text:list><text:list-item><text:p>one</text:p><text:list><text:list-item><text:p>two</text:p><text:list><text:list-item><text:p>three</text:p></text:list-item></text:list></text:list-item></text:list></text:list-item></text:list>
        </draw:text-box></draw:frame>
        <draw:frame presentation:class="title" presentation:placeholder="true" svg:x="0cm" svg:y="0cm" svg:width="1cm" svg:height="1cm"><draw:text-box/></draw:frame>
        <draw:custom-shape svg:x="0cm" svg:y="0cm" svg:width="1cm" svg:height="1cm"><text:p>in a shape</text:p></draw:custom-shape></draw:page>
        <draw:page draw:name="b" draw:style-name="dp2"><draw:frame svg:x="0cm" svg:y="0cm" svg:width="1cm" svg:height="1cm"><draw:text-box><text:p>secret</text:p></draw:text-box></draw:frame></draw:page>
        </office:presentation></office:body></office:document-content>"#;
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.presentation");
    package.set("content.xml", content.as_bytes().to_vec());
    let shown = html(
        &package.write().expect("it writes"),
        SlideFormat::OpenDocument,
    );
    for part in [
        r#"<p><span class="slide-bullet">•</span>one</p><p style="margin-left:1em;"><span class="slide-bullet">•</span>two</p><p style="margin-left:2em;"><span class="slide-bullet">•</span>three</p>"#,
        "<p>in a shape</p>",
        "1 / 1",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains("secret"), "{shown}");
    assert_eq!(
        shown.matches("slide-shape").count(),
        2,
        "the empty placeholder isn't shown: {shown}"
    );
}

/// A text shape at the top left showing `paragraphs`.
fn text_shape(paragraphs: &str) -> String {
    shape("", &frame(0, 0, 100, 100), paragraphs)
}

/// A relationships part naming `inner`.
fn relationships(inner: &str) -> Vec<u8> {
    format!(r#"<Relationships xmlns="{RELATIONSHIPS}">{inner}</Relationships>"#).into_bytes()
}

#[test]
fn slides_hidden_with_false_are_left_out() {
    let shown_slide = slide(&text_shape("<a:p><a:r><a:t>seen</a:t></a:r></a:p>"), "true");
    let hidden = slide(
        &text_shape("<a:p><a:r><a:t>secret</a:t></a:r></a:p>"),
        "false",
    );
    let shown = html(
        &pptx(&[&shown_slide, &hidden], &["rId1", "rId2"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains("seen") && !shown.contains("secret"),
        "{shown}"
    );
}

#[test]
fn symbol_font_bullets_show_as_bullets() {
    let tree = text_shape(
        r#"<a:p><a:pPr><a:buFont typeface="Wingdings"/><a:buChar char="§"/></a:pPr><a:r><a:t>square</a:t></a:r></a:p><a:p><a:pPr><a:buChar char="–"/></a:pPr><a:r><a:t>dash</a:t></a:r></a:p>"#,
    );
    let shown = html(
        &pptx(&[&slide(&tree, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains(r#"<span class="slide-bullet">•</span>square"#),
        "{shown}"
    );
    assert!(
        shown.contains(r#"<span class="slide-bullet">–</span>dash"#),
        "{shown}"
    );
}

#[test]
fn placeholders_without_a_place_on_the_layout_take_the_masters() {
    // The layout's body 1 names no place: the master's is used, not
    // that of the layout's other body.
    let layout = [
        shape(r#"<p:ph type="body" idx="1"/>"#, "", "<a:p/>"),
        shape(
            r#"<p:ph type="body" idx="2"/>"#,
            &frame(0, 0, 100, 100),
            "<a:p/>",
        ),
    ]
    .concat();
    let master = format!(
        r#"<p:sldMaster {P}><p:cSld><p:spTree>{}</p:spTree></p:cSld></p:sldMaster>"#,
        shape(
            r#"<p:ph type="body"/>"#,
            &frame(0, 3_429_000, 12_192_000, 3_429_000),
            "<a:p/>"
        )
    );
    let layout_relationships = relationships(&format!(
        r#"<Relationship Id="rM" Type="{TYPES}/slideMaster" Target="../slideMasters/slideMaster1.xml"/>"#
    ));
    // Shrunk to fit: half the body's 24 points.
    let tree = shape(
        r#"<p:ph idx="1"/>"#,
        "",
        "<a:p><a:r><a:t>From the master</a:t></a:r></a:p>",
    )
    .replace(
        "<a:bodyPr/>",
        r#"<a:bodyPr><a:normAutofit fontScale="50000"/></a:bodyPr>"#,
    );
    let shown = html(
        &pptx(
            &[&slide(&tree, "1")],
            &["rId1"],
            &layout,
            &[
                (
                    "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
                    &layout_relationships,
                ),
                ("ppt/slideMasters/slideMaster1.xml", master.as_bytes()),
            ],
        ),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains(r#"style="left:0.000%;top:50.000%;width:100.000%;height:50.000%"><div class="slide-text" style="font-size:1.250cqw"><p><span class="slide-bullet">•</span>From the master</p>"#),
        "{shown}"
    );
}

#[test]
fn alternate_content_shows_its_choice() {
    let tree = format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="p14">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
        text_shape("<a:p><a:r><a:t>choice</a:t></a:r></a:p>"),
        text_shape("<a:p><a:r><a:t>fallback</a:t></a:r></a:p>"),
    );
    let shown = html(
        &pptx(&[&slide(&tree, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(
        shown.contains("choice") && !shown.contains("fallback"),
        "{shown}"
    );
}

#[test]
fn a_flood_of_placeholders_is_quick() {
    // Many placeholders on the layout, and many on the slide showing
    // nothing: each is looked up without copying the layout's.
    let count = 50_000;
    let layout: String = (0..count)
        .map(|index| {
            shape(
                &format!(r#"<p:ph idx="{index}"/>"#),
                &frame(0, 0, 100, 100),
                "<a:p/>",
            )
        })
        .collect();
    let tree: String = (0..count)
        .map(|index| {
            format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="s"/><p:cNvSpPr/><p:nvPr><p:ph idx="{index}"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>"#
            )
        })
        .collect();
    let file = pptx(&[&slide(&tree, "1")], &["rId1"], &layout, &[]);
    let started = std::time::Instant::now();
    let shown = html(&file, SlideFormat::PowerPoint);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert!(shown.contains("1 / 1"), "{shown}");
}

#[test]
fn one_layout_is_read_once_for_many_slides() {
    // A layout whose relationships are long, named by 300 slides.
    let padding: String = (0..20_000)
        .map(|index| {
            format!(
                r#"<Relationship Id="r{index}" Type="{TYPES}/image" Target="../media/x{index}.png"/>"#
            )
        })
        .collect();
    let layout_relationships = relationships(&padding);
    let one = slide(&text_shape("<a:p><a:r><a:t>x</a:t></a:r></a:p>"), "1");
    let slides: Vec<&str> = std::iter::repeat_n(one.as_str(), 300).collect();
    let list: Vec<String> = (1..=300).map(|index| format!("rId{index}")).collect();
    let list: Vec<&str> = list.iter().map(String::as_str).collect();
    let file = pptx(
        &slides,
        &list,
        "",
        &[(
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            &layout_relationships,
        )],
    );
    let started = std::time::Instant::now();
    let shown = html(&file, SlideFormat::PowerPoint);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(shown.contains("300 / 300"));
}

#[test]
fn one_slide_stops_at_the_html_limit() {
    // Ampersands grow five times when escaped.
    let text = text_shape(&format!(
        "<a:p><a:r><a:t>{}</a:t></a:r></a:p>",
        "&amp;".repeat(19_000)
    ));
    let tree = text.repeat(150);
    let shown = html(
        &pptx(&[&slide(&tree, "1")], &["rId1"], "", &[]),
        SlideFormat::PowerPoint,
    );
    assert!(shown.contains("Too much to show here"), "noted");
    assert!(shown.len() < MAX_HTML + 200_000, "{} bytes", shown.len());
    assert!(shown.ends_with("</div>"), "the HTML closes");
}

/// An OpenDocument presentation whose `office:presentation` holds
/// `pages`, with `styles` as its `styles.xml` if given.
fn odp(pages: &str, styles: Option<&str>) -> Vec<u8> {
    const NAMES: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.presentation");
    package.set(
        "content.xml",
        format!(
            r#"<office:document-content {NAMES}><office:body><office:presentation>{pages}</office:presentation></office:body></office:document-content>"#
        )
        .into_bytes(),
    );
    if let Some(styles) = styles {
        package.set(
            "styles.xml",
            format!(r#"<office:document-styles {NAMES}>{styles}</office:document-styles>"#)
                .into_bytes(),
        );
    }
    package.write().expect("it writes")
}

/// A slide with one text box holding `text`.
fn odp_page(text: &str) -> String {
    format!(
        r#"<draw:page><draw:frame svg:x="1cm" svg:y="1cm" svg:width="10cm" svg:height="5cm"><draw:text-box>{text}</draw:text-box></draw:frame></draw:page>"#
    )
}

#[test]
fn wide_slides_keep_their_shape() {
    // A3, wider than 1,000 points.
    let styles = r#"<office:automatic-styles><style:page-layout style:name="PM1"><style:page-layout-properties fo:page-width="42cm" fo:page-height="29.7cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="PM1"/></office:master-styles>"#;
    let shown = html(
        &odp(&odp_page("<text:p>A3</text:p>"), Some(styles)),
        SlideFormat::OpenDocument,
    );
    assert!(shown.contains("aspect-ratio:1.414 / 1"), "{shown}");
}

#[test]
fn opendocument_empty_lines_and_list_headers_have_no_bullet() {
    let shown = html(
        &odp(
            &[
                odp_page(
                    "<text:list><text:list-header><text:p>Heading</text:p></text:list-header><text:list-item><text:p/></text:list-item><text:list-item><text:p>item</text:p></text:list-item></text:list>",
                ),
                // Only empty lines: nothing to show.
                odp_page("<text:list><text:list-item><text:p/></text:list-item></text:list><text:p> </text:p>"),
            ]
            .concat(),
            None,
        ),
        SlideFormat::OpenDocument,
    );
    assert!(
        shown
            .contains(r#"<p>Heading</p><p><br></p><p><span class="slide-bullet">•</span>item</p>"#),
        "{shown}"
    );
    assert!(shown.contains("2 / 2"), "{shown}");
    assert_eq!(shown.matches("slide-shape").count(), 1, "{shown}");
}

#[test]
fn opendocument_tables_spaces_and_moved_shapes() {
    let pages = r#"<draw:page><draw:frame svg:x="0cm" svg:y="0cm" svg:width="28cm" svg:height="5cm"><table:table><table:table-row><table:table-cell table:number-columns-spanned="2"><text:p>wide</text:p></table:table-cell><table:covered-table-cell/></table:table-row><table:table-row><table:table-cell><text:p>a<text:s text:c="3"/>b</text:p></table:table-cell><table:table-cell><text:p>c
            d</text:p></table:table-cell></table:table-row></table:table></draw:frame>
        <draw:frame draw:transform="rotate (0) translate (14cm 0cm)" svg:width="14cm" svg:height="1cm"><draw:text-box><text:p>moved</text:p></draw:text-box></draw:frame></draw:page>"#;
    let shown = html(&odp(pages, None), SlideFormat::OpenDocument);
    for part in [
        r#"<tr><td colspan="2"><p>wide</p></td></tr><tr><td><p>a   b</p></td><td><p>c d</p></td></tr>"#,
        r#"style="left:50.000%;top:0.000%;width:50.000%;"#,
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

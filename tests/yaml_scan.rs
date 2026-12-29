use yamark::core::source::{SourceBuffer, Span};
use yamark::core::yaml::{format_flow_table, format_simple_yaml_line};
use yamark::core::yaml_scan::{
    YamlIndicatorKind, YamlLineKind, YamlPropertyTokenKind, YamlScalarTokenKind, scan_yaml_lines,
};

#[test]
fn plain_text_does_not_hide_indicators_or_start_properties() {
    let input =
        "O'Brien: [Sam's hat, 'tea, cake', *Kim's] # not: &another\napi:v1: a [draft # note\n";
    let source = SourceBuffer::new(input.to_owned());
    let scan = scan_yaml_lines(&source, Span::new(0, input.len()));
    let first = &scan.lines[0];
    let punctuation: String = first
        .indicators
        .iter()
        .map(|i| source.slice(i.span))
        .collect();
    assert_eq!(punctuation, ":[,,]");
    assert_eq!(first.properties.len(), 1);
    assert_eq!(source.slice(first.properties[0].span), "*Kim's");
    let second = &scan.lines[1];
    assert_eq!(second.indicators.len(), 1);
    assert_eq!(source.slice(second.scalar.unwrap().span), "a [draft");
}

#[test]
fn standalone_formatters_only_split_at_flow_separators() {
    assert_eq!(
        format_simple_yaml_line("api:v1: [Sam's hat,'a,b',[x,y]]"),
        "api:v1: [Sam's hat, 'a,b', [x,y]]"
    );
    let row = "- {D'Angelo: 'x,y',api:v1: [a,b]}";
    let expected = "- {D'Angelo: 'x,y', api:v1: [a,b]}";
    assert_eq!(format_simple_yaml_line(row), expected);
    assert_eq!(format_flow_table(row), expected);
}

#[test]
fn standalone_lines_allow_adjacent_values_after_simple_keys() {
    assert_eq!(format_simple_yaml_line("'k:1':[a,b]"), "'k:1': [a, b]");
    assert_eq!(
        format_simple_yaml_line("key:{a: 1,b: 2}"),
        "key: {a: 1, b: 2}"
    );
    let tagged = "!<tag:example.com,2026:config> scalar";
    assert_eq!(format_simple_yaml_line(tagged), tagged);
}

#[test]
fn standalone_formatters_keep_the_separator_after_a_property_only_key() {
    assert_eq!(
        format_simple_yaml_line("a: [&empty : value,*empty]"),
        "a: [&empty : value, *empty]"
    );
    assert_eq!(format_simple_yaml_line("!!str : [a,b]"), "!!str : [a, b]");
    let row = "- {&empty !!str : value,!!str key : *empty}";
    let expected = "- {&empty !!str : value, !!str key: *empty}";
    assert_eq!(format_simple_yaml_line(row), expected);
    assert_eq!(format_flow_table(row), expected);
}

#[test]
fn standalone_formatters_preserve_flow_alias_names() {
    assert_eq!(format_simple_yaml_line("*db:1 : dev"), "*db:1 : dev");
    assert_eq!(format_simple_yaml_line("&db: [ a ,b ]"), "&db: [ a ,b ]");
    assert_eq!(format_simple_yaml_line("&db#1 : [a,b]"), "&db#1 : [a,b]");
    let commented = "&db:1 'host' # ports: [80,443]";
    assert_eq!(format_simple_yaml_line(commented), commented);
    let row = "- {*db:1 : dev,owner: *O'Brien}";
    assert_eq!(format_simple_yaml_line(row), row);
    assert_eq!(format_flow_table(row), row);
}

#[test]
fn yaml_line_scanner_records_ranges_kinds_indicators_and_scalars() {
    let input = "---\nitems:\n  - \"one\"\n# fmt: skip\n...\n";
    let source = SourceBuffer::new(input.to_owned());
    let scan = scan_yaml_lines(&source, Span::new(0, input.len()));

    assert_eq!(scan.source_scans, 1);
    assert_eq!(scan.lines.len(), 5);
    assert_eq!(scan.lines[0].kind, YamlLineKind::DocumentMarker);
    assert_eq!(scan.lines[1].kind, YamlLineKind::Other);
    assert_eq!(scan.lines[2].indent, 2);
    assert_eq!(scan.lines[3].kind, YamlLineKind::Directive);
    assert_eq!(scan.lines[4].kind, YamlLineKind::DocumentMarker);

    assert_eq!(
        scan.lines[1]
            .indicators
            .iter()
            .map(|indicator| indicator.kind)
            .collect::<Vec<_>>(),
        vec![YamlIndicatorKind::MappingValue]
    );
    assert_eq!(
        scan.lines[2].indicators[0].kind,
        YamlIndicatorKind::SequenceEntry
    );
    assert_eq!(
        scan.lines[2].scalar.as_ref().map(|scalar| scalar.kind),
        Some(YamlScalarTokenKind::DoubleQuoted)
    );
    assert_eq!(source.slice(scan.lines[2].scalar.unwrap().span), "\"one\"");
}

#[test]
fn yaml_line_scanner_classifies_markers_with_trailing_content() {
    let input = "--- # document\n  --- plain\n... # end\n--- [\"x # fmt: skip\", &a v, *a]\n";
    let source = SourceBuffer::new(input.to_owned());
    let scan = scan_yaml_lines(&source, Span::new(0, input.len()));

    assert_eq!(scan.lines[0].kind, YamlLineKind::DocumentMarker);
    assert_eq!(scan.lines[1].kind, YamlLineKind::Other);
    assert_eq!(scan.lines[2].kind, YamlLineKind::DocumentMarker);
    let inline = &scan.lines[3];
    assert_eq!(inline.kind, YamlLineKind::DocumentMarker);
    assert_eq!(
        source.slice(inline.scalar.unwrap().span),
        "[\"x # fmt: skip\", &a v, *a]"
    );
    assert_eq!(source.slice(inline.properties[1].span), "*a");
}

#[test]
fn yaml_line_scanner_classifies_standard_yaml_directives() {
    let input = "%YAML 1.2\n%TAG !e! tag:example.com,2026:\n---\nkey: value\n";
    let source = SourceBuffer::new(input.to_owned());
    let scan = scan_yaml_lines(&source, Span::new(0, input.len()));

    assert_eq!(scan.lines[0].kind, YamlLineKind::Directive);
    assert_eq!(scan.lines[1].kind, YamlLineKind::Directive);
    assert_eq!(scan.lines[2].kind, YamlLineKind::DocumentMarker);
    assert_eq!(scan.lines[3].kind, YamlLineKind::Other);
}

#[test]
fn yaml_line_scanner_records_tag_anchor_and_alias_property_tokens() {
    let input = "name: &team#1 !markdown value\nall *: *team#1\n";
    let source = SourceBuffer::new(input.to_owned());
    let scan = scan_yaml_lines(&source, Span::new(0, input.len()));

    assert_eq!(
        scan.lines[0]
            .properties
            .iter()
            .map(|property| (property.kind, source.slice(property.span)))
            .collect::<Vec<_>>(),
        vec![
            (YamlPropertyTokenKind::Anchor, "&team#1"),
            (YamlPropertyTokenKind::Tag, "!markdown"),
        ]
    );
    assert_eq!(
        scan.lines[0]
            .scalar
            .as_ref()
            .map(|scalar| { (scalar.kind, source.slice(scalar.span),) }),
        Some((YamlScalarTokenKind::Plain, "value"))
    );
    assert_eq!(
        scan.lines[1]
            .properties
            .iter()
            .map(|property| (property.kind, source.slice(property.span)))
            .collect::<Vec<_>>(),
        vec![(YamlPropertyTokenKind::Alias, "*team#1")]
    );
    assert_eq!(scan.lines[1].scalar, None);
    assert_eq!(scan.lines[1].indicators.len(), 1);
    assert_eq!(
        scan.lines[1].indicators[0].kind,
        YamlIndicatorKind::MappingValue
    );
}

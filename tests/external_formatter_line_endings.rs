use assert_cmd::Command;

const CONFIG: &str = "tests/fixtures/external_formatter_line_endings.toml";

fn assert_format(source: &str, expected: &str, path: &str) {
    for input in [source, expected] {
        Command::cargo_bin("yamark")
            .unwrap()
            .args(["format", "--stdin-file-path", path, "--config", CONFIG])
            .write_stdin(input)
            .assert()
            .success()
            .stderr("")
            .stdout(expected.to_owned());
    }
}

#[test]
fn external_formatter_keeps_fences_and_yaml_scalars_line_delimited() {
    for newline in ["\r\n", "\n", "\r"] {
        for (source, path) in [
            ("```python\nx=1\nx\n```\n\nAfter.\n", "input.md"),
            (
                "```{python}\n#| fig-width: [3,4]\nx=1\nx\n```\n\nAfter.\n",
                "input.qmd",
            ),
            (
                "# fmt: python\ncode: |\n  x=1\n  x\nother: 1\n",
                "input.yaml",
            ),
        ] {
            let source = source.replace('\n', newline);
            let expected = source.replace("x=1", "x = 1").replace("[3,4]", "[3, 4]");
            assert_format(&source, &expected, path);
        }
    }
}

#[test]
fn quarto_separator_matches_the_emitted_option_line_ending() {
    let expected = "```{r,echo=FALSE}\n#| label: first\r\r#| eval: false\nx = 1\n```\n";
    for input in [
        "```{r,echo=FALSE}\n#| label: first\r\r#| eval: false\nx=1\n```\n",
        "```{r,echo=FALSE}\n#| label: first\r  \n#| eval: false\nx=1\n```\n",
        expected,
    ] {
        Command::cargo_bin("yamark")
            .unwrap()
            .args([
                "format",
                "--stdin-file-path",
                "post.qmd",
                "--config",
                "tests/fixtures/fence_info_formatters.toml",
                "--verify",
            ])
            .write_stdin(input)
            .assert()
            .success()
            .stderr("")
            .stdout(expected);
    }
}

#[test]
fn external_formatter_keeps_safe_renderer_separators() {
    for separator in ["\r\n", "\n\n", "  \r\n"] {
        let source =
            format!("```{{python,echo=FALSE}}\n#| label: first\n{separator}  #@ note\nx=1\n```\n");
        assert_format(&source, &source.replace("x=1", "x = 1"), "post.qmd");
    }
}

#[test]
fn external_formatter_line_ending_fixtures_keep_exact_bytes() {
    for (source, path) in [
        (
            include_str!("fixtures/external_formatter_crlf.md"),
            "input.md",
        ),
        (
            include_str!("fixtures/external_formatter_crlf.yaml"),
            "input.yaml",
        ),
        (
            include_str!("fixtures/external_formatter_cr.md"),
            "input.md",
        ),
    ] {
        assert_format(source, source, path);
    }
}

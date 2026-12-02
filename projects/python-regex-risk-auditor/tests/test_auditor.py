import json

from regex_auditor import Severity, analyze_source
from regex_auditor.analyzer import Diagnostic, findings_json, scan_path
from regex_auditor.pattern import PatternSyntaxError, analyze_pattern


def test_safe_nested_and_ambiguous_patterns() -> None:
    assert analyze_pattern(r"^[A-Z]{2}\d{4}$") == []
    assert analyze_pattern(r"(a+)+$")[0].rule == "nested-repetition"
    assert analyze_pattern(r"(a|aa)+b")[0].rule == "overlapping-alternatives"


def test_ast_call_sites_provenance_and_adversarial_guidance() -> None:
    source = 'import re\nrx = re.compile(r"(a+)+$")\nrx.fullmatch(value)\n'
    findings = analyze_source(source, "sample.py")
    assert len(findings) == 1
    finding = findings[0]
    assert (finding.path, finding.line, finding.column, finding.call) == ("sample.py", 3, 1, "rx.fullmatch")
    assert "long run" in finding.adversarial_input
    assert analyze_source('re.search("(a+)+", value)', min_severity=Severity.HIGH)


def test_malformed_and_unsupported_regex_syntax_is_diagnosed() -> None:
    try:
        analyze_pattern("(abc")
    except PatternSyntaxError as error:
        assert "unterminated group" in str(error)
    else:
        raise AssertionError("malformed group accepted")
    diagnostics: list[Diagnostic] = []
    assert analyze_source('re.search(r"(?=x)", value)', diagnostics=diagnostics) == []
    assert diagnostics and "unsupported" in diagnostics[0].message


def test_scan_stability_and_exclusions(tmp_path) -> None:
    (tmp_path / "ok.py").write_text('re.search(r"(a|aa)+b", value)\n')
    (tmp_path / "skip.py").write_text('re.search(r"(a+)+", value)\n')
    diagnostics: list[Diagnostic] = []
    findings = scan_path(tmp_path, excludes=("skip.py",), diagnostics=diagnostics)
    assert [item.path for item in findings] == ["ok.py"]
    encoded = findings_json(findings)
    assert encoded == json.dumps(json.loads(encoded), sort_keys=True, indent=2)
    assert findings[0].line == 1 and findings[0].column == 1

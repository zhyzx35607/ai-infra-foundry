from regex_auditor import Severity, analyze_source
from regex_auditor.pattern import analyze_pattern


def test_nested_repetition_and_wildcard_are_reported_with_spans() -> None:
    findings = analyze_source('import re\nre.search(r"(a+)+$", data)\n')

    assert [(item.rule, item.confidence, item.line, item.column) for item in findings] == [
        ("nested-repetition", "structural", 2, 1)
    ]


def test_safe_patterns_and_severity_threshold() -> None:
    assert analyze_pattern(r"^[A-Z]{2}\d{4}$") == []
    findings = analyze_source('re.match(r".*foo", value)', min_severity=Severity.HIGH)
    assert findings == []


def test_compiled_alias_and_substitution_apis() -> None:
    source = '''
import re
rx = re.compile(r"(a|aa)+b")
rx.fullmatch(value)
re.sub(r"(x+)+", replacement, value)
'''
    findings = analyze_source(source)
    assert {item.rule for item in findings} == {"nested-repetition", "overlapping-alternatives"}
    assert {item.call for item in findings} == {"rx.fullmatch", "re.sub"}


def test_dynamic_pattern_is_ignored() -> None:
    findings = analyze_source('re.search(prefix + user_value, data)\n')
    assert findings == []


def test_nested_ambiguity_is_bounded() -> None:
    assert analyze_pattern("(" * 5000 + "a" + ")" * 5000) == []

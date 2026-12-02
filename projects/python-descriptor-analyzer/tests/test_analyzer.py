from pathlib import Path

from descriptor_analyzer import analyze_source, scan_paths


def test_models_descriptor_mro_slots_and_dynamic_lookup():
    fixture = Path(__file__).parent / "fixtures" / "resolution.py"
    result = analyze_source(fixture.read_text(), str(fixture))
    classes = {item["name"]: item for item in result["classes"]}
    assert classes["Combined"]["mro"] == ["Combined", "Left", "Root", "Right"]
    symbols = {(item["class"], item["name"]): item for item in result["symbols"]}
    assert symbols[("Data", "item")]["data_descriptor"] is True
    assert symbols[("NonData", "__get__")]["non_data_descriptor"] is True
    assert symbols[("Combined", "slot")]["kind"] == "slot"
    findings = {item["kind"]: item for item in result["findings"]}
    assert findings["shadowed_descriptor"]["location"]["line"] == 33
    assert findings["shadowed_descriptor"]["evidence"][0]["file"] == str(fixture)
    assert findings["dynamic_lookup"]["confidence"] == "medium"
    assert "mro_override" in findings


def test_cli_scan_limits_and_source_diagnostics(tmp_path):
    (tmp_path / "a.py").write_text("class A:\n    pass\n")
    (tmp_path / "b.py").write_text("class B(:\n")
    result = scan_paths([tmp_path], max_files=1)
    assert len(result["results"]) == 1
    assert result["diagnostics"]


def test_instance_assignment_shadows_non_data_descriptor():
    result = analyze_source("class D:\n    def __get__(self, obj, owner): return 1\nclass C:\n    value = D()\n    def f(self):\n        self.value = 2\n")
    finding = next(item for item in result["findings"] if item["kind"] == "descriptor_shadowing")
    assert finding["location"]["line"] == 6
    assert finding["confidence"] == "high"

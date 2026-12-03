from pathlib import Path

from descriptor_analyzer import analyze_source, query_source, scan_paths


def test_models_descriptor_mro_slots_and_dynamic_lookup():
    fixture = Path(__file__).parent / "fixtures" / "resolution.py"
    result = analyze_source(fixture.read_text(), str(fixture))
    classes = {item["name"]: item for item in result["classes"]}
    assert classes["Combined"]["mro"] == ["Combined", "Left", "Right", "Root"]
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


def test_query_models_data_descriptor_instance_shadow_and_c3_order():
    source = """class Data:
    def __get__(self, obj, owner): return 1
    def __set__(self, obj, value): pass
class Base:
    value = Data()
class Left(Base): pass
class Right(Base):
    value = 2
class Child(Left, Right): pass
"""
    data = query_source(source, "Child", "value")
    assert data["owner"] == "Right"
    assert data["decision"] == "class_attribute"
    assert [item["class"] for item in data["trace"]] == ["Child", "Left", "Right", "Base"]
    class_access = query_source(source, "Child", "value", "class")
    assert class_access["decision"] == "class_attribute"


def test_queries_distinguish_data_descriptor_and_instance_dictionary_shadowing():
    source = """class Data:
    def __get__(self, obj, owner): return 1
    def __set__(self, obj, value): pass
class NonData:
    def __get__(self, obj, owner): return 2
class Example:
    data = Data()
    method = NonData()
    def __init__(self):
        self.data = 3
        self.method = 4
"""
    data = query_source(source, "Example", "data")
    method = query_source(source, "Example", "method")
    assert data["decision"] == "data_descriptor"
    assert method["decision"] == "non_data_descriptor"
    assert method["owner"] == "Example"


def test_index_covers_class_bases_assignments_properties_and_protocol_methods():
    result = analyze_source("""class Descriptor:
    def __get__(self, obj, owner): return 1
    def __set__(self, obj, value): pass
class Base:
    @property
    def value(self): return 2
class Child(Base):
    field = Descriptor()
""")
    classes = {item["name"]: item for item in result["classes"]}
    symbols = {(item["class"], item["name"]): item for item in result["symbols"]}
    assert classes["Child"]["bases"] == ["Base"]
    assert symbols[("Child", "field")]["kind"] == "descriptor"
    assert symbols[("Base", "value")]["kind"] == "property"
    assert symbols[("Descriptor", "__get__")]["data_descriptor"] is True
    assert symbols[("Descriptor", "__set__")]


def test_reports_ambiguous_base_lookup_and_dynamic_mutation():
    result = analyze_source("""class Left:
    value = 1
class Right:
    value = 2
class Child(Left, Right): pass
def mutate(obj, name, value):
    setattr(obj, name, value)
""")
    findings = {item["kind"] for item in result["findings"]}
    assert "ambiguous_mro_lookup" in findings
    assert "unsupported_dynamic_mutation" in findings
    assert result["classes"][-1]["dynamic_mutation"] is False

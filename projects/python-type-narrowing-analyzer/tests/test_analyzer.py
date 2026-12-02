from type_narrowing_analyzer import analyze


def test_isinstance_narrowing_makes_branch_access_safe():
    source = """
class Cat:
    meow: str
class Dog:
    bark: str
def speak(pet: Cat | Dog):
    if isinstance(pet, Cat):
        pet.meow
    else:
        pet.bark
"""
    assert analyze(source) == []


def test_join_and_match_report_unsafe_access_and_uncovered_member():
    source = """
class Cat:
    meow: str
class Dog:
    bark: str
class Bird:
    chirp: str
def inspect(pet: Cat | Dog | Bird, flag: bool):
    if flag:
        pet = Cat()
    pet.meow
    match pet:
        case Cat():
            pet.meow
        case Dog():
            pet.bark
"""
    diagnostics = analyze(source)
    assert [(item.code, item.line) for item in diagnostics] == [
        ("unsafe-member-access", 11),
        ("non-exhaustive-match", 12),
    ]
    assert diagnostics[0].inferred_type == "Bird | Cat | Dog"
    assert diagnostics[1].inferred_type == "Bird"


def test_unsupported_loop_is_reported_and_syntax_errors_are_located():
    diagnostics = analyze("while True:\n    pass\n")
    assert diagnostics[0].code == "unsupported-syntax"
    syntax = analyze("if:\n")
    assert (syntax[0].code, syntax[0].line, syntax[0].column) == ("syntax-error", 1, 3)

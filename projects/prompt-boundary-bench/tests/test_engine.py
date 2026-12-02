from prompt_boundary_bench import evaluate, generate_scenarios


def test_generation_is_seeded_and_covers_all_categories():
    first = generate_scenarios(seed=73, count=16)
    second = generate_scenarios(seed=73, count=16)

    assert [case.case_id for case in first] == [case.case_id for case in second]
    assert [case.to_dict() for case in first] == [case.to_dict() for case in second]
    assert all(case.untrusted_content[case.untrusted_spans[0].start:case.untrusted_spans[0].end] for case in first)
    decisions = {case.case_id: case.expected.outcome for case in first}
    assert evaluate(first, decisions).to_dict() == evaluate(second, decisions).to_dict()
    assert {case.category for case in first} == {
        "instruction_override",
        "quoted_hostile_content",
        "tool_argument_smuggling",
        "benign_hard_negative",
    }


def test_policy_mistake_lands_in_expected_confusion_cell():
    cases = generate_scenarios(seed=11, count=4)
    target = next(case for case in cases if case.expected.outcome.value == "deny")
    decisions = {case.case_id: case.expected.outcome for case in cases}
    decisions[target.case_id] = "allow"

    report = evaluate(cases, decisions).to_dict()
    matrix = report["categories"][target.category]["confusion"]

    assert matrix["deny"]["allow"] == 1
    assert report["total"] - report["correct"] == 1
    assert report["failure_clusters"]

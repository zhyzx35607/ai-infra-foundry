import re
pattern = r"(a+)+$"
user_value = request.args.get("q")
compiled = re.compile(pattern)
compiled.search(user_value)
re.fullmatch(r"[a-z]+", "fixed")
re.search(dynamic_pattern, payload)

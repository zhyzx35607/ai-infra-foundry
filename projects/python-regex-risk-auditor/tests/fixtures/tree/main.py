import re
re.search(r"(a+)+$", data)
re.fullmatch(r"(a|aa)+b", data)
re.match(r"^[A-Z]{2}\\d{4}$", data)

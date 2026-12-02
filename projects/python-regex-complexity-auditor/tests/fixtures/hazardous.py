import re

re.search(r"(a+)+$", candidate)
compiled = re.compile(r"(ab|a)+c")
compiled.match(candidate)

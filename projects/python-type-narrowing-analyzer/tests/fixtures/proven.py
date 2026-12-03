def proven(value):
    if isinstance(value, int):
        if isinstance(value, str):
            return "impossible"
        if value is None:
            return "also impossible"
        if isinstance(value, int):
            return "implied"
        return "int"
    if value is None:
        if value is not None:
            return "impossible"
        return "none"
    return "other"


def early(flag):
    if flag:
        return 1
        print("unreachable")
    return 0

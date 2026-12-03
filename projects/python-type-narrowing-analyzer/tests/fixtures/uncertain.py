def uncertain(value, dynamic):
    if isinstance(value, int):
        dynamic(value)
        if isinstance(value, str):
            return "maybe"
    try:
        if value is None:
            return None
    except Exception:
        pass
    return value

def parse_checked(data):
    length = int.from_bytes(data[:2], "big")
    if length > 4096:
        raise ValueError("packet too large")
    return bytearray(length)

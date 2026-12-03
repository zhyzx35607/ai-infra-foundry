def parse_unchecked(data, stream):
    length = int.from_bytes(data, "big")
    allocated = bytearray(length)
    body = stream.read(length + 1)
    return allocated + body

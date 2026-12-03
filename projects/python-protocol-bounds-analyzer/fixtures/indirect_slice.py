def parse_indirect(data):
    wire_length = int.from_bytes(data[:2], "big")
    bounded_length = wire_length
    if bounded_length > 1024:
        raise ValueError("payload too large")
    start = 2
    end = start + bounded_length
    return data[start:end]

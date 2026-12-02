def read_safely(path):
    with open(path) as handle:
        return handle.read()

class DomainError(Exception):
    pass

class SpecificError(DomainError):
    pass

def origin():
    raise SpecificError("broken")

def relay():
    origin()

def handled():
    try:
        relay()
    except DomainError:
        pass
    finally:
        cleanup()

def dynamic():
    plugin()

def ineffective():
    try:
        print("safe")
    except LookupError:
        pass

def cleanup():
    return None

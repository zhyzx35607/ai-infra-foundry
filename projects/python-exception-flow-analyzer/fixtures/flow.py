class DomainError(Exception):
    pass


class SpecificError(DomainError):
    pass


class OtherError(Exception):
    pass


class FinalError(Exception):
    pass


class ErrorMixin:
    pass


class MixedError(ErrorMixin, Exception):
    pass


class Widget:
    pass


def origin():
    raise SpecificError("broken")


def relay():
    origin()


def outer():
    relay()


def subclass_handler():
    try:
        outer()
    except DomainError:
        pass
    except SpecificError:
        pass


def ineffective_handler():
    try:
        return 1
    except OtherError:
        pass


def multiple_inheritance_handler():
    try:
        raise MixedError("mixed inheritance")
    except Exception:
        pass


def finally_override():
    try:
        origin()
    finally:
        raise FinalError("cleanup failed")


def finally_return():
    try:
        origin()
    finally:
        return None


def finally_reraise():
    try:
        raise ValueError("pending")
    finally:
        raise


def dynamic():
    plugin()


def dynamic_constructor():
    Widget()


def lexical_container():
    def nested_helper():
        raise KeyError("nested")

    return None


def unrelated_nested_call():
    nested_helper()


def builtin_raise():
    raise ValueError("invalid input")

def clean_context(path):
    with open(path) as handle:
        return handle.read()


def early_return(path, condition):
    handle = open(path)  # noqa: SIM115
    if condition:
        return handle
    handle.close()


def exception_leak(path):
    handle = open(path)  # noqa: SIM115
    risky_operation()  # noqa: F821
    handle.close()


def ownership_transfer(path):
    handle = open(path)  # noqa: SIM115
    consume(handle)  # noqa: F821

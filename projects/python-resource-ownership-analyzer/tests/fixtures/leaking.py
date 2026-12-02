def leaks_on_error(path):
    handle = open(path)  # noqa: SIM115
    perform_work()  # noqa: F821
    handle.close()

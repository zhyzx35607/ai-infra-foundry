def mutate_shared(seed):
    first = seed
    second = first
    second.append("changed")
    return second


def helper(value):
    return value


def caller(items):
    alias = helper(items)
    alias.clear()


def capture(state):
    def update():
        state.append(1)
    return update

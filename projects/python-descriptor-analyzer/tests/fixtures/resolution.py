class Data:
    @property
    def item(self):
        return 1


class NonData:
    def __get__(self, instance, owner):
        return 2


class Root:
    marker = 3


class Left(Root):
    pass


class Right(Root):
    marker = 4


class Combined(Left, Right):
    __slots__ = ("slot",)

    def __getattribute__(self, name):
        return super().__getattribute__(name)

    def __init__(self):
        self.item = 5
        self.method = 6
        self.slot = 7

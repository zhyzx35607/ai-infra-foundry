def records():
    yield from range(10)


rows = records()
cache = list(rows)
for row in rows:
    pass

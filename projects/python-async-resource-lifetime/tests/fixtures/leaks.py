async def leaks(factory):
    stream = await factory.open()
    return stream


async def branch_leak(factory, condition):
    client = await factory.connect()
    if condition:
        await client.close()
        return
    return

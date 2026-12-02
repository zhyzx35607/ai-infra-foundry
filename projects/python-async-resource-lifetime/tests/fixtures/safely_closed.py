async def safely_closed(factory):
    stream = await factory.open()
    try:
        await stream.read()
    finally:
        await stream.close()


async def managed(factory):
    async with factory.session() as client:
        await client.fetch()

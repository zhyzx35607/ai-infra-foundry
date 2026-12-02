async def alias_case(factory, choose):
    stream = await factory.open()
    alias = stream
    if choose:
        await alias.close()

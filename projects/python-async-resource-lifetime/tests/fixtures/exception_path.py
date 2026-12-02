async def exception_path(factory):
    lock = await factory.acquire()
    try:
        await factory.work()
    except RuntimeError:
        return
    await lock.release()

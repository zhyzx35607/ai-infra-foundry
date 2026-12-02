import asyncio


async def re_raise():
    try:
        await work()
    except asyncio.CancelledError:
        raise


async def swallowed():
    try:
        await work()
    except asyncio.CancelledError:
        return None


async def delayed_cleanup():
    try:
        await work()
    finally:
        await cleanup()


async def child():
    await work()


async def parent():
    task = asyncio.create_task(child())
    await task

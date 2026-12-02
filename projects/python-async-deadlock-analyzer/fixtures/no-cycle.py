import asyncio


async def worker():
    await asyncio.sleep(0)


task = asyncio.create_task(worker())

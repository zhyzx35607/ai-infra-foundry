import asyncio

async def worker():
    pass

async def joined():
    task = asyncio.create_task(worker())
    await task

async def grouped():
    async with asyncio.TaskGroup() as group:
        group.create_task(worker())

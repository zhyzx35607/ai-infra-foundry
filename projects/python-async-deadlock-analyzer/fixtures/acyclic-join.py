import asyncio


async def child():
    await asyncio.sleep(0)


async def parent():
    child_task = asyncio.create_task(child())
    await child_task
    second_child_task = asyncio.create_task(child())
    await second_child_task

parent_task = asyncio.create_task(parent())

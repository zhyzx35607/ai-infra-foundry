import asyncio


async def worker(event):
    await event.wait()

async def main(event):
    asyncio.create_task(worker(event))
    await asyncio.gather(worker(event), worker(event))

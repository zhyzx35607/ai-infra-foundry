import asyncio

async def worker():
    pass

async def serve():
    task = asyncio.create_task(worker())
    return

async def dropped():
    worker()

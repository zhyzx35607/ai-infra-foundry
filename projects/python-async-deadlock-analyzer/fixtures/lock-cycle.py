import asyncio

lock = asyncio.Lock()


async def alpha():
    async with lock:
        await beta_task


async def beta():
    async with lock:
        await alpha_task


alpha_task = asyncio.create_task(alpha())
beta_task = asyncio.create_task(beta())

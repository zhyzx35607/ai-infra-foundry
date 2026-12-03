import asyncio

first_lock = asyncio.Lock()
second_lock = asyncio.Lock()

async def alpha(first, second):
    async with first:
        await second.acquire()

async def beta(first, second):
    async with second:
        await first.acquire()

alpha_task = asyncio.create_task(alpha(first_lock, second_lock))
beta_task = asyncio.create_task(beta(first_lock, second_lock))

import asyncio


async def alpha():
    await beta_task

async def beta():
    await alpha_task

alpha_task = asyncio.create_task(alpha())
beta_task = asyncio.create_task(beta())

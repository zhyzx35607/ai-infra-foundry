import asyncio


async def alpha(condition):
    if condition:
        await beta_task

async def beta():
    await alpha_task

alpha_task = asyncio.create_task(alpha(True))
beta_task = asyncio.create_task(beta())

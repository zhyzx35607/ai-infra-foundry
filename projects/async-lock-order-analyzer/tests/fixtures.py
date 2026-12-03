"""Source fixture builders kept as source text to avoid executing examples."""

ACYCLIC = '''
async def left(a, b):
    async with a:
        async with b:
            pass
'''

DIRECT_CYCLE = ACYCLIC + '''
async def right(a, b):
    async with b:
        async with a:
            pass
'''

HELPER_CYCLE = '''
async def forward(a, b):
    async with a:
        async with b:
            pass
async def backward(a, b):
    async with b:
        async with a:
            pass
async def run(a, b):
    await forward(a, b)
    await backward(a, b)
'''

DYNAMIC = '''
async def unknown(lock, method):
    await getattr(lock, method)()
'''

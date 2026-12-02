import asyncio
import sqlite3


def unsafe_write():
    connection = sqlite3.connect(":memory:")
    cursor = connection.cursor()
    cursor.execute("INSERT INTO items VALUES (1)")


def retry_commit():
    connection = sqlite3.connect(":memory:")
    for attempt in retry():
        connection.execute("UPDATE items SET value = 2")
        connection.commit()


async def shared_task():
    connection = sqlite3.connect(":memory:")
    asyncio.create_task(worker(connection))


def retry():
    return ()


async def worker(connection):
    return None

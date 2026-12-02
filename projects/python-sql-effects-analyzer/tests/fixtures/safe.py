import sqlite3


def safe_write():
    connection = sqlite3.connect(":memory:")
    with connection:
        cursor = connection.cursor()
        cursor.execute("INSERT INTO items VALUES (1)")


def read_only():
    connection = sqlite3.connect(":memory:")
    connection.execute("SELECT * FROM items")

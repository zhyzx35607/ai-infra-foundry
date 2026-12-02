import sqlite3

def lookup(name):
    query = f"SELECT * FROM users WHERE name = '{name}'"
    return query

user = request.args["name"]
sql = lookup(user)
cursor.execute(sql)

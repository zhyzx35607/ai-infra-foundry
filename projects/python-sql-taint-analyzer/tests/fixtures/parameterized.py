import sqlite3

user = request.args["name"]
cursor.execute("SELECT * FROM users WHERE name = ?", (user,))

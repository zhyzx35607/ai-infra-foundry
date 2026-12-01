CREATE TABLE left_side (id INT, right_id INT REFERENCES right_side(id));
CREATE TABLE right_side (id INT, left_id INT REFERENCES left_side(id));

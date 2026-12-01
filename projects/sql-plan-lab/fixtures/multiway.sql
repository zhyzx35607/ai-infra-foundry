SELECT customers.id FROM customers JOIN orders ON customers.id = orders.customer_id JOIN lineitems ON orders.id = lineitems.order_id WHERE customers.region = 'west';

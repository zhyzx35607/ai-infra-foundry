package planner

func SyntheticCatalog(seed int64) Catalog {
	_ = seed
	return Catalog{Tables: map[string]Table{
		"customers": {Name: "customers", Rows: 100000, Columns: map[string]Column{"id": {Distinct: 100000, Indexed: true}, "region": {Distinct: 8, Indexed: true}, "status": {Distinct: 4}}},
		"orders":    {Name: "orders", Rows: 1000000, Columns: map[string]Column{"id": {Distinct: 1000000, Indexed: true}, "customer_id": {Distinct: 90000, Indexed: true}, "status": {Distinct: 5, Indexed: true}}},
		"lineitems": {Name: "lineitems", Rows: 5000000, Columns: map[string]Column{"order_id": {Distinct: 950000, Indexed: true}, "sku": {Distinct: 120000, Indexed: true}, "quantity": {Distinct: 20}}},
		"products":  {Name: "products", Rows: 120000, Columns: map[string]Column{"sku": {Distinct: 120000, Indexed: true}, "category": {Distinct: 40, Indexed: true}}},
	}}
}

package simulator

import "math/rand"

// Generate returns a repeatable synthetic workload for a fixed seed.
func Generate(seed int64, count int, bucket string, maxAt int64, maxCost int64) []Request {
	if count <= 0 || maxAt < 0 || maxCost <= 0 {
		return nil
	}
	rng := rand.New(rand.NewSource(seed))
	out := make([]Request, count)
	for i := range out {
		at := int64(0)
		if maxAt > 0 {
			at = rng.Int63n(maxAt + 1)
		}
		out[i] = Request{ID: fmtID(i), At: at, Bucket: bucket, Cost: 1 + rng.Int63n(maxCost), Weight: 1 + rng.Int63n(10)}
	}
	return out
}

func fmtID(i int) string {
	const digits = "0123456789"
	if i == 0 {
		return "r0"
	}
	b := make([]byte, 0, 12)
	for i > 0 {
		b = append(b, digits[i%10])
		i /= 10
	}
	for l, r := 0, len(b)-1; l < r; l, r = l+1, r-1 {
		b[l], b[r] = b[r], b[l]
	}
	return "r" + string(b)
}

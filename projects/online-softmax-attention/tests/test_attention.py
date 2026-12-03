import unittest

import numpy as np

from online_attention import dense_attention, tiled_attention


class TiledAttentionTests(unittest.TestCase):
    def test_uneven_tiles_combined_masks_and_workspace_accounting(self):
        rng = np.random.default_rng(19)
        query = (rng.standard_normal((2, 7, 4)) * 9).astype(np.float64)
        key = (rng.standard_normal((2, 10, 4)) * 9).astype(np.float64)
        value = rng.standard_normal((2, 10, 3))
        padding = np.zeros((2, 10), dtype=bool)
        padding[0, (0, 4)] = True
        padding[1, :] = True

        expected = dense_attention(query, key, value, causal=True, key_padding_mask=padding)
        actual, stats = tiled_attention(
            query,
            key,
            value,
            query_tile_size=3,
            key_tile_size=4,
            causal=True,
            key_padding_mask=padding,
            return_stats=True,
        )

        np.testing.assert_allclose(actual, expected, rtol=1e-12, atol=1e-12)
        np.testing.assert_array_equal(actual[1], np.zeros_like(actual[1]))
        self.assertEqual(stats.input_bytes, query.nbytes + key.nbytes + value.nbytes)
        self.assertEqual(stats.output_bytes, actual.nbytes)
        self.assertLessEqual(stats.peak_score_workspace_shape[0], 3)
        self.assertLessEqual(stats.peak_score_workspace_shape[1], 4)
        self.assertLessEqual(stats.peak_score_workspace_elements, 3 * 4)
        self.assertGreater(stats.score_workspace_allocations, 0)

    def test_rank_two_float32_matches_dense_under_extreme_logits(self):
        query = np.array([[80.0, -75.0], [-80.0, 75.0], [1.0, 2.0]], dtype=np.float32)
        key = np.array([[2.0, 0.0], [-2.0, 0.0], [0.0, 2.0], [0.0, -2.0], [1.0, 1.0]])
        value = np.arange(15, dtype=np.float32).reshape(5, 3)
        padding = np.array([False, False, True, True, True])

        expected = dense_attention(query, key, value, key_padding_mask=padding)
        actual = tiled_attention(
            query,
            key,
            value,
            query_tile_size=2,
            key_tile_size=1,
            key_padding_mask=padding,
        )
        np.testing.assert_allclose(actual, expected, rtol=2e-6, atol=2e-6)


if __name__ == "__main__":
    unittest.main()

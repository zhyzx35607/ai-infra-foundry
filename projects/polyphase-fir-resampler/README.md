# Polyphase FIR Resampler

A Rust library and command-line tool for stateful rational-rate audio conversion. It uses a reduced integer rate ratio, a Kaiser-windowed sinc low-pass filter, and a precomputed polyphase coefficient bank. The library has no runtime dependency. The WAV command uses `hound` for local file I/O.

## Stream behavior

For input rate `input_rate` and output rate `output_rate`, the ratio is reduced to `up/down = output_rate/input_rate`. Output frame `n` is aligned to input time `n * down / up`. The filter is centered and uses zero-valued samples outside the stream boundaries.

With `N` input frames, `flush` emits exactly `ceil(N * up / down)` output frames per channel. During streaming, `process_interleaved` emits only frames whose future filter support has arrived. Its maximum lookahead latency is `half_width` input frames, or `half_width / input_rate` seconds. Flushing zero-pads the right edge, emits the remaining aligned frames, and is idempotent. `reset` clears phase, counters, and retained history.

Input chunks must contain complete interleaved frames. The processor retains only input history still needed by future filter outputs. Channels are filtered independently.

## Filter quality

`Quality::HIGH_QUALITY` uses 193 taps per phase, Kaiser beta 8.6, and a cutoff at 90% of the smaller input/output Nyquist frequency. `Quality::BALANCED` uses 97 taps per phase, beta 7.5, and an 88% cutoff. Each phase is normalized for unity DC gain. `ResamplerConfig::new` accepts custom half-width, beta, and cutoff values within validated bounds.

## CLI

Convert a WAV file to 16-bit PCM while preserving its channel count:

```text
cargo run --release -- convert input.wav output.wav --rate 16000 --quality high
```

The converter accepts PCM integer WAV at 8–32 bits and IEEE float32 WAV. It reads and processes 1,024-frame chunks and writes the flushed tail before finalizing the output file.

Run direct-convolution, output-count, chunk-boundary, and frequency-response verification:

```text
cargo run --release -- verify --seed 51 --rates 48000:16000,44100:48000,16000:48000 --random-chunks --json
```

The direct reference comparison tolerance is `1e-5`. Frequency response is measured on a 512-step grid across the input Nyquist frequency for up to 16 representative phases. Passband error is the worst magnitude deviation in dB through 75% of the configured cutoff. For decimation, stopband attenuation is measured from 105% of output Nyquist. For interpolation, it is measured from halfway between the configured cutoff and input Nyquist. The high-quality preset must provide at least 50 dB stopband attenuation at those declared edges.

Benchmark standard speech and music rate pairs:

```text
cargo run --release -- bench --rates 48000:16000,44100:48000,16000:48000
```

The benchmark reports output samples per second, peak retained input payload bytes, passband error and its edge, and stopband attenuation and its edge.

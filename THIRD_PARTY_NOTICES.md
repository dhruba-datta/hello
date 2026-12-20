# Third-Party Notices

Hello's own source code is covered by the root [`LICENSE`](LICENSE). Rust and TypeScript
dependencies keep their own licenses, as recorded in `Cargo.lock` and each package's metadata.

## Bundled runtime libraries

The packaged app includes these libraries, each under the MIT License:

| Component | License |
|-----------|---------|
| ONNX Runtime 1.23.2 | MIT |
| Moonshine | MIT |
| Sparkle | MIT |
| transcribe.cpp (through the `transcribe-cpp` crate) | MIT |
| llama.cpp server (`hello-polish`, runs the AI polish model) | MIT |

## Icons

The line icons in the app are from [Lucide](https://lucide.dev), under the ISC License. Some of
them come from Feather, under the MIT License, Copyright (c) 2013-2022 Cole Bemis.

> ISC License
>
> Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather (MIT).
> All other copyright (c) for Lucide are held by Lucide Contributors 2022.
>
> Permission to use, copy, modify, and/or distribute this software for any purpose with or without
> fee is hereby granted, provided that the above copyright notice and this permission notice appear
> in all copies.
>
> THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS
> SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE
> AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
> WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT,
> NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE
> OF THIS SOFTWARE.

## Models

Hello doesn't bundle speech or AI models. They are downloaded on request, or placed by the user, and
each keeps its own license:

| Model | License |
|-------|---------|
| Whisper (base, large-v3-turbo) | MIT |
| Whisper large-v3-turbo Bangla fine-tune | Apache-2.0 |
| CAM++ speaker embedding model | Apache-2.0 |
| Parakeet, Moonshine and the other catalog models | See each model's source page |
| Qwen3 4B (AI polish, downloaded only when AI polish is turned on) | Apache-2.0 |

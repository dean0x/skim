# Word list of `cl100k_base`

- `cl100k_base.tiktoken` is the public word list of OpenAI, unchanged.
- Source: <https://openaipublic.blob.core.windows.net/encodings/cl100k_base.tiktoken>
- SHA-256: `223921b76ee99bde995b7ff738513eef100fb51d18c93597a113bcffe865b2a7`, the value in `tiktoken_ext/openai_public.py` of <https://github.com/openai/tiktoken>.
- Licence: MIT, see `LICENSE` in this folder.

`build.rs` makes the lookup table of `src/cl100k.rs` from this file at each build. There is no generated file in the repository.

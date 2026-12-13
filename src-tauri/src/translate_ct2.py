# -*- coding: utf-8 -*-
"""把一批文本从日语翻成中文。输入/输出都是 JSON 文件，方便 Rust 传参与回收。

模型是 CTranslate2 格式的 OPUS-MT（ja-zh），分词用同目录下的 SentencePiece。
由 videoMag 打包的 Python 运行时调用，不单独分发。
"""
import argparse
import json
import os


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model-dir", required=True)
    ap.add_argument("--input", required=True)
    ap.add_argument("--output", required=True)
    args = ap.parse_args()

    import ctranslate2
    import sentencepiece

    translator = ctranslate2.Translator(args.model_dir, device="cpu", compute_type="int8")
    sp_src = sentencepiece.SentencePieceProcessor(
        os.path.join(args.model_dir, "source.spm")
    )
    sp_tgt = sentencepiece.SentencePieceProcessor(
        os.path.join(args.model_dir, "target.spm")
    )

    with open(args.input, "r", encoding="utf-8") as f:
        texts = json.load(f)

    tokenized = [sp_src.encode(t, out_type=str) + ["</s>"] for t in texts]
    results = translator.translate_batch(tokenized, num_hypotheses=1)
    out = [sp_tgt.decode(r.hypotheses[0]) for r in results]

    with open(args.output, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False)


if __name__ == "__main__":
    main()

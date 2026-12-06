#!/usr/bin/env bun
// Downloads the models the agent runs (Silero VAD, about 2 MB; Parakeet TDT
// 0.6B v3 int8, about 670 MB; the Piper French voice, about 63 MB; Kokoro-82M
// v1.0 int8 with its English voice, about 93 MB) into ./models (gitignored)
// and checks each against its pinned SHA-256. Safe to re-run: a file that
// already matches is left alone.
//
//   bun scripts/fetch-models.ts [models-dir]
import { rename, rm } from "node:fs/promises";
import { basename, dirname, resolve } from "node:path";
import { $ } from "bun";

interface Model {
  name: string;
  url: string;
  sha256: string;
  licence: string;
}

const models: Model[] = [
  {
    name: "silero_vad.onnx",
    url: "https://github.com/snakers4/silero-vad/raw/v5.1.2/src/silero_vad/data/silero_vad.onnx",
    sha256: "2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f",
    licence: "MIT (snakers4/silero-vad v5.1.2)",
  },
  {
    name: "parakeet-tdt-0.6b-v3/nemo128.onnx",
    url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/nemo128.onnx",
    sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
    licence:
      "CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "parakeet-tdt-0.6b-v3/encoder-model.int8.onnx",
    url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/encoder-model.int8.onnx",
    sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
    licence:
      "CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "parakeet-tdt-0.6b-v3/decoder_joint-model.int8.onnx",
    url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/decoder_joint-model.int8.onnx",
    sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
    licence:
      "CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "parakeet-tdt-0.6b-v3/vocab.txt",
    url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/vocab.txt",
    sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    licence:
      "CC BY 4.0 (NVIDIA parakeet-tdt-0.6b-v3, ONNX export by istupakov, attribution in crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "piper/fr_FR-siwis-medium.onnx",
    url: "https://huggingface.co/rhasspy/piper-voices/resolve/b9110752e0ab85cfcf6fc4606b9a08df4c5c1c25/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx",
    sha256: "b1d946fd68d0347155fa59bce0a018924abbef3c1561181db45ca463d83963ef",
    licence:
      "CC BY 4.0 (SIWIS dataset, University of Edinburgh; Piper voice fr_FR-siwis-medium by rhasspy, commercial use allowed with attribution, see crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "piper/fr_FR-siwis-medium.onnx.json",
    url: "https://huggingface.co/rhasspy/piper-voices/resolve/b9110752e0ab85cfcf6fc4606b9a08df4c5c1c25/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json",
    sha256: "3b3efdbcdcae930c40d8255527170ec5c87bf05e510b67f53d75fd028df40f43",
    licence:
      "CC BY 4.0 (SIWIS dataset, University of Edinburgh; Piper voice fr_FR-siwis-medium by rhasspy, commercial use allowed with attribution, see crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "kokoro-82m-v1.0/model_quantized.onnx",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/onnx/model_quantized.onnx",
    sha256: "fbae9257e1e05ffc727e951ef9b9c98418e6d79f1c9b6b13bd59f5c9028a1478",
    licence:
      "Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "kokoro-82m-v1.0/tokenizer.json",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/tokenizer.json",
    sha256: "77a02c8e164413299b4b4c403b14f8e0e1c1b727db4d46a09d6327b861060a34",
    licence:
      "Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)",
  },
  {
    name: "kokoro-82m-v1.0/voices/af_heart.bin",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_heart.bin",
    sha256: "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b",
    licence:
      "Apache-2.0 (Kokoro-82M v1.0 by hexgrad, ONNX export by onnx-community, see crates/wavix-agent/fixtures/README.md)",
  },
];

const dir = resolve(process.argv[2] ?? `${import.meta.dir}/../models`);

async function sha256Of(path: string): Promise<string> {
  const hasher = new Bun.CryptoHasher("sha256");
  const reader = Bun.file(path).stream().getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    hasher.update(value);
  }
  return hasher.digest("hex");
}

async function present(path: string, want: string): Promise<boolean> {
  return (await Bun.file(path).exists()) && (await sha256Of(path)) === want;
}

for (const model of models) {
  const target = `${dir}/${model.name}`;
  await $`mkdir -p ${dirname(target)}`;
  if (await present(target, model.sha256)) {
    console.log(`ok       ${model.name}`);
    continue;
  }
  console.log(`fetching ${model.name} (${model.licence})`);
  const partial = `${dirname(target)}/.${basename(model.name)}.${process.pid}.part`;
  try {
    const response = await fetch(model.url, { redirect: "follow" });
    if (!response.ok) throw new Error(`${model.url} answered ${response.status}`);
    await Bun.write(partial, response);
    const got = await sha256Of(partial);
    if (got !== model.sha256) {
      throw new Error(`${model.name} has sha256 ${got}, expected ${model.sha256}`);
    }
    await rename(partial, target);
  } catch (error) {
    await rm(partial, { force: true });
    console.error(`error: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
  console.log(`ok       ${model.name}`);
}

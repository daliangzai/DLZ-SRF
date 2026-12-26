# 第三方数据与许可

DLZ-SRF 的程序代码以 MITNC-1.0 许可发布（见 `LICENSE`）。

发布包内还附带两份由上游开放数据生成的运行时数据，它们各自保留上游许可：

| 发布包内文件 | 来源 | 上游版本 | 许可 |
| --- | --- | --- | --- |
| `data/lexicon.txt` | [iDvel/rime-ice](https://github.com/iDvel/rime-ice) 的 `cn_dicts/` 词表，经 `scripts/build-lexicon.ps1` 与 `srf dict import` 转换 | commit `fbcc4a40e88062ec5924df7b302dc4c0e9f45359` | GPL-3.0 |
| `data/grammars/zh-hans-t-essay-bgw.gram` | [lotem/rime-octagram-data](https://github.com/lotem/rime-octagram-data) | commit `f8ce3b534733e489a8470a7c2adf5a154e8ea069` | LGPL-3.0 |

- `data/lexicon.txt` 是 rime-ice 词表的转换产物，按 GPL-3.0 许可随包分发；完整许可文本见
  `licenses/GPL-3.0.txt`。上游源码与生成脚本可从上面的仓库和本仓库 `scripts/build-lexicon.ps1` 获取。
- `data/grammars/zh-hans-t-essay-bgw.gram` 原样取自 rime-octagram-data，按 LGPL-3.0 许可分发；
  完整许可文本见 `licenses/LGPL-3.0.txt`。
- 拆字表 `data/radicals.txt` 与英文补全词表 `data/en_dict.txt` 由 `scripts/build-plugin-data.py`
  从 rime-ice 生成，已编译进 `DLZ-SRF.exe`，同样随 GPL-3.0 来源声明。

程序本身不内嵌搜狗输入法的任何二进制文件；`data/fixtures/` 下的本机实测快照不随发布包分发。
# cidian-rs

Copyright (c) 2026 Hao Cheng (Yousa-Mirage)

MIT License. Source: https://github.com/Yousa-Mirage/cidian-rs

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

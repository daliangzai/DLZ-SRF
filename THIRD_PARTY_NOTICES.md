# 第三方数据与许可

DLZ-SRF 的程序代码以 MIT 许可发布（见 `LICENSE`）。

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

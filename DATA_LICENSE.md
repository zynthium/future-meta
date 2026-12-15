# Data License & Attribution Notice / 数据声明与许可边界

## 1. Separation of Code and Data / 代码与数据许可分离

- **Code & Documentation (`MIT License`)**: All source code, build scripts, and documentation in `zynthium/future-meta` (including the Rust crate `future-meta`, Python package `future-meta`, CLI tools, and workflow scripts) are licensed under the [MIT License](https://github.com/zynthium/future-meta/blob/main/LICENSE).
- **Published Data (`NOT covered by MIT`)**: The MIT License **does NOT apply** to the compiled fee, margin, and contract specification datasets published by this project — including `manifest.json`, `update-state.json`, `latest.fmeta.zst`, `data-*` GitHub Release assets, and curated exchange parameter configurations under `config/`.

## 2. Official Sources & Attribution / 官方来源与归属

All futures fee, margin, trading-calendar, and contract specification records distributed through `future-meta` are compiled from publicly announced official documents and settlement parameter releases of the six futures exchanges in Mainland China:

- Shanghai Futures Exchange (**SHFE** / 上海期货交易所)
- Shanghai International Energy Exchange (**INE** / 上海国际能源交易中心)
- Dalian Commodity Exchange (**DCE** / 大连商品交易所)
- Zhengzhou Commodity Exchange (**CZCE** / 郑州商品交易所)
- China Financial Futures Exchange (**CFFEX** / 中国金融期货交易所)
- Guangzhou Futures Exchange (**GFEX** / 广州期货交易所)

All underlying exchange names, official notices, and rights remain the property of their respective exchanges.

## 3. Permitted Use & Redistribution Boundary / 使用与再分发边界

- Published snapshots are provided strictly as **factual reference material** for research, backtesting, and software development.
- By distributing compiled snapshots, `zynthium/future-meta` **does not grant** any commercial redistribution, resale, or bulk-mirroring license over exchange-published data beyond what is permitted by applicable law and each exchange's own website terms of service.
- Downstream users redistributing or incorporating the datasets into commercial services or public mirrors are solely responsible for verifying compliance with applicable exchange rules and local law.
- Fee and margin calculation helpers (`*_amount`) use IEEE 754 `f64` arithmetic for estimation only and do not constitute clearing/settlement advice or official billing statements.

## 4. Corrections & Takedown Requests / 更正与下架联系

If you identify an error in compiled exchange parameters or represent a rights holder requesting correction or removal of specific material, please open an issue on [GitHub Issues](https://github.com/zynthium/future-meta/issues) or use GitHub Private Vulnerability Reporting ([SECURITY.md](https://github.com/zynthium/future-meta/blob/main/SECURITY.md)) for sensitive notices.

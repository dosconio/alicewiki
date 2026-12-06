# AF/FS benchmark 说明

本目录包含两类用途不同的程序：

- `test_*.cpp`：给 `af-fs-graph` 流水线生成访存 Trace，验证数组轴、结构体字段和全局变量布局判决；
- `sharing_bench*`：给外部计时或 perfparse 使用，不能直接当作图分析回归夹具。

## 主流水线

当前仓库路径不是 Makefile 默认的 `/her/alicewiki` 时，需要覆盖 `awiki_path`：

```bash
make awiki_path=/workspace/Ascend-env/alicewiki SRCS=test_fields2.cpp
make awiki_path=/workspace/Ascend-env/alicewiki SRCS=test_fields2.cpp run
make awiki_path=/workspace/Ascend-env/alicewiki SRCS=test_fields2.cpp opt
make awiki_path=/workspace/Ascend-env/alicewiki SRCS=test_fields2.cpp report
make awiki_path=/workspace/Ascend-env/alicewiki SRCS=test_fields2.cpp verify
```

默认分析参数为 `window=30000ns`、`k=1`、`g=15`、`gamma=10`、`line=64`。
时间窗使用墙钟纳秒，换机器、编译优化级别或采样率后必须重新标定。

LLVM 插件和运行时默认从 `$(affspath)/field_analysis/build` 读取；外部 DWARF 工具可用
`DBG_VIEWTYPE=/path/to/dbg-viewtype` 覆盖。

`sum`（与 `report` 相同）在原报告后调用 Rust `conflict_resolver`，为每个结构体数组
追加原布局、仅字段重排、数组转置/转SoA和组合变换的四行比较表，同时列出轴序、步长及空间占用。
`summarier` 统一搜索普通转置、多字段 partial-SoA 和完整 SoA；评价器直接回放它的最佳决策，
再将同一策略应用到建议字段布局并复算，不重复搜索，也不保证组合全局最优。
它读取 `opt` 已生成的产物，不重新采样。使用前先构建两个 debug 程序：

```bash
cargo build --manifest-path ../cache/af-fs-graph/summarier/Cargo.toml
cargo build --manifest-path ../cache/af-fs-graph/conflict_resolver/Cargo.toml
```

从旧版本升级时，在输入产物目录执行 `make opt sum`，重新生成包含完整布局的 schema 3 判决；
无需重新采集 Trace。之后可单独执行 `make sum`。默认程序路径为
`$(affspath)/conflict_resolver/target/debug/conflict_resolver`，可通过
`CONFLICT_RESOLVER=/path/to/conflict_resolver` 覆盖，也可以指定已构建的 release 版本。
评价参数来自同一次 make 调用的 `K/G/GAMMA/LINE`，应与生成现有产物时一致。
输出及诊断会保存到 `reports/$(TAG).txt`；评价失败时 make 返回失败，报告仍保留。
报告入口使用 `/bin/bash` 的 `pipefail`，不会由 `tee` 掩盖失败状态。

默认报告保留各维度编号、类型、尺寸、决策、四方案比较表及推荐布局；省略维度权重诊断、逐字段流步长、搜索说明和物理分区明细。
执行 `make sum DETAIL=1` 可显示完整报告；直接运行 `summarize.py` 或 `conflict_resolver` 时使用 `--detail`。

`verify` 只统计报告中的动作数量；严格的数学与格式回归在
`cache/af-fs-graph/test/run_all_tests.py`。


## test_fields2 的完整源码性能对照

`test_fields2.cpp` 保留为原始 Trace 夹具，其原始 GameConfig 读写存在非原子竞争。
完整性能对照另外生成保留 A-D 全部操作的两份 C++：两版共同用 atomic_ref 修复配置竞争，
布局改写版再应用字段拆分、轴置换与全局放置。原始 10 轮和延长迭代分别报告。
源码和实测结果见 [完整源码对照](../cache/af-fs-graph/test/performance/TEST_FIELDS2_RESULTS.md)。

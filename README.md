# mos_暗角 / mos_vignette

EffectCraft 外部效果辅助程序（`mos.vignette`，分类 `MOS 风格化 / MOS Stylize`）。

- 对应 AE 原插件：S_Vignette (`S_Vignette`)
- 状态：**v1.0.0 已实现并完成单元测试与 EffectCraft 端到端验证**
- 二进制：`effectcraft-helper-mos-vignette`（`padding: false`，单输入）

## 功能特性

- **超椭圆 / Squircle 距离场**：`roundness` 从 `0%`（矩形/圆角矩形方框）平滑过渡到 `50%`（超椭圆）与 `100%`（正圆/椭圆），溢出安全 `L_p` 范数计算 + 五次 Smootherstep（C² 连续）羽化过渡，杜绝阶梯与暗带。
- **几何控制**：支持 `radius`（`0–200%`）、`feather`（`1–100%`）、`aspect_ratio`（`0.2–5.0`）、`center`（点坐标，按缓冲区像素空间对齐，兼容 `scale` 与 `origin`）。
- **4 种混合模式**：
  - `0`: Normal（正常）— 边缘向指定颜色过渡
  - `1`: Multiply（正片叠底）— 光学染色暗角，线性保留 HDR
  - `2`: Soft Light（柔光）— W3C HDR 连续柔光公式，温和电影感压暗
  - `3`: Exposure Darken（曝光压暗）— 真正线性光 `2^(EV × mask)` 曝光调节（`-6..+2 EV`），严格保留 HDR 色相与饱和度
- **辅助合成**：`opacity`、`color`、`invert`（反相聚光框）、`preserve_alpha`（是否保留原透明通道）、`mix`（`0%` 位级恒等无损返回）。
- **多线程与安全**：纯 Rust `engine.rs`（无 `serde_json` / `std::io` / `lang` 依赖），`std::thread::scope` 并行分块渲染，全面防 `NaN`/`Inf`/负 Alpha。

## 参数总览（12 项参数 / 16 个 `flat` 槽位）

| 分组 | 参数 ID | 中文 / 英文 | 类型 | 默认值 | 范围 |
| --- | --- | --- | --- | --- | --- |
| 顶层 | `opacity` | 不透明度 % / Opacity % | slider | `75.0` | `0–100` |
| 顶层 | `radius` | 半径 % / Radius % | slider | `75.0` | `0–200` |
| 顶层 | `feather` | 羽化 % / Feather % | slider | `45.0` | `1–100` |
| 顶层 | `roundness` | 圆度 % / Roundness % | slider | `100.0` | `0–100` |
| 形状 / Shape | `center` | 中心位置 / Center | point | `[0.5, 0.5]` | 图层比例 |
| 形状 / Shape | `aspect_ratio` | 宽高比 / Aspect Ratio | slider | `1.0` | `0.2–5.0` |
| 外观 / Appearance | `blend_mode` | 混合模式 / Blend Mode | popup | `0` | Normal / Multiply / Soft Light / Exposure Darken |
| 外观 / Appearance | `color` | 暗角颜色 / Color | color | `[0, 0, 0, 1]` | RGBA |
| 外观 / Appearance | `exposure_darken` | 曝光压暗 (EV) / Exposure Darken (EV) | slider | `-2.0` | `-6.0–+2.0` |
| 外观 / Appearance | `invert` | 反相 (聚光框) / Invert (Spotlight) | checkbox | `false` | bool |
| 合成 / Composite | `preserve_alpha` | 保留透明通道 / Preserve Alpha | checkbox | `true` | bool |
| 合成 / Composite | `mix` | 总体混合 % / Mix % | slider | `100.0` | `0–100` |

## 目录结构

```text
mos_暗角/
  helper/
    Cargo.toml
    Cargo.lock
    src/
      engine.rs     纯 Rust 渲染内核与单元测试
      manifest.rs   EffectCraft API 2 清单与 flat 解析
      lang.rs       mos-suite.json / 环境变量双语检测
      i18n.json     完整中英文词条表
      main.rs       EffectCraft Helper Protocol v1 外壳
  tools/
    test_helper.py  协议、算法断言、视觉样例与 effectcraft-cli 端到端测试
  tests/
    out/            测试生成 PNG（不入库）
```

## 构建与测试

```bash
cargo test --manifest-path helper/Cargo.toml --offline
cargo build --release --manifest-path helper/Cargo.toml --offline
mkdir -p dist && cp helper/target/release/effectcraft-helper-mos-vignette dist/effectcraft-helper-mos-vignette
chmod +x dist/effectcraft-helper-mos-vignette
python3 tools/test_helper.py dist/effectcraft-helper-mos-vignette
```

运行时语言优先级：`MOS_NAMES_LANG` / `MOS_PARAMS_LANG` > `MOS_LANG` > `mos-suite.json`（默认中文）。

## 许可

Apache-2.0，见 `LICENSE`。

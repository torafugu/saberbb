# 死球回避モデルの比較

Python 3.10 以上で、環境変数 `SABERBB_DB` に設定した SQLite を読み取り専用で開きます。
リポジトリのルートで実行します。全年度が対象です。

```sh
python3 tools/diagnostics/hbp_model_audit.py > hbp_models.json
```

単年度に絞る場合は次のように指定します。

```sh
python3 tools/diagnostics/hbp_model_audit.py --season 2028 > hbp_models_2028.json
```

## 読み方

`seasons` の各年度で、まず `warnings` と `eye_sources` を確認します。
`candidates` は PR #523 以降に回避判定を記録した投球数です。
古い死球は `untracked_hbp` に分けます。新旧の記録が混在すると、
全投球を分母とする `candidates_per_1000_pitches` は過小になり得ます。

| モデル | 認識時間の基準 | 反応時間 | 加速度 |
|---|---:|---:|---:|
| previous | 180 ms | 100 ms | 14 m/s² |
| A | 200 ms | 110 ms | 10 m/s² |
| B | 220 ms | 110 ms | 8 m/s² |
| C（current） | 230 ms | 120 ms | 6 m/s² |

すべてのモデルで動作誤差は 3.5 cm です。`models` の `expected_hbp` は
`modeled_candidates` 球について回避失敗確率を合計した値です。
打者の選球眼は年度別能力値を優先し、欠損時は最新年度に限り現行値、それ以外は 0 とします。
当日の調子や乱数を再現しないため、現行モデルの期待値も実測と異なります。
投球列を固定しており、死球で打席が終了した場合の後続の配球や得点は再計算しません。

- `breakdowns` は球速（km/h）、球種、身体への食い込み（cm）、投手の制球力の各区分です。食い込み別の母集団は候補球のみです。
- `control` は登板して投球した投手の基礎制球力です。単純平均と投球数加重平均の差には起用の偏りが表れます。未取得の投手は平均から除きます。
- `rms_miss_zone` はゾーン座標での狙いと実投球の距離の二乗平均平方根、`mean_abs_x_miss_cm` は横方向の平均絶対誤差です。
- `scored` は投手成績に計上された四球・暴投です。集計キャッシュが未準備か対象試合を網羅していない場合は null です。

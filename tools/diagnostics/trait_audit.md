# 資質と成長幅の検証

Python 3.10 以上、環境変数 `SABERBB_DB` を使用。データベースは読み取り専用で開く。最初の年度更新を済ませてから実行する。

```sh
python3 tools/diagnostics/trait_audit.py --founding-525 > trait_audit.json
python3 tools/diagnostics/trait_audit.py --founding-525 --csv > player_growth.csv
```

PR #525 適用後に創設ドラフトをしたリーグ限定で `--founding-525` を付ける。
旧セーブや通常生成ではこの指定を外す。旧選手の後付け資質は入団時の能力を決めていない。

年度指定の例は `--start 2026 --end 2031`。指定しなければ最初と最後の能力履歴を使う。
年度更新時に翌年の能力が記録されるため、比較可能な年度は成績の年度と異なることがある。
両端の年度に同じ選手の同じ能力が存在する場合のみ採用。守備は複数ポジションの平均、投球は本職投手、打撃は野手を対象とする。

- `pairs` に能力の組ごとの人数とピアソン相関を出力する。初期値は `r_initial`、最終値は `r_final`、成長幅は `r_growth`。変動がない場合や人数不足は null。
- `r_without_bonus` は最初の比較年度の値から創設時の資質補正だけを逆算した参考値。ドラフト選抜や起用のやり直しは含まない。年齢、練習、出場量も相関に影響する。
- `skills` の `r_trait_initial` は資質と初期値の相関、`growth` は成長幅の分布、`growth_by_origin` は出身区分別の分布。p10 と p90 は下位10%と上位10%の境界。declining は低下人数。
- CSV は選手・能力ごとに1行。球速は km/h、その他の速度は m/s。反応時間は秒で、成長幅と相関では短縮がプラス。headroom は開始時の上限までの余地で、加齢や消耗も含む。latest_rate と latest_mastery は期間指定にかかわらず最新プロフィールの習得速度・習得度。

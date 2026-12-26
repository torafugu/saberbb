# 試合進行の処理時間

Windows コマンドプロンプトで既存セーブのパスを SABERBB_DB に設定し、リポジトリのルートから起動する。

```cmd
set "SABERBB_DB=C:\path\to\saberbb.db"
cargo run --release --features desktop -- --gui
```

管理画面の「試合進行」で対象シーズンを選ぶ。1節だけ計測するには「進行単位」を「節単位」にし、「進める節数」を1のまま「実行」を押す。「診断付き」はオフでよい。「シーズン単位」では振替を含む残り全試合を進める。

起動時に既存DBにも検索用インデックスを追加する。再セットアップは不要。最初のインデックス作成時間と日程生成は計測対象外。計測は既定で有効。無効にする場合は同じ端末で `set "SABERBB_PERF=0"` を実行してから再起動する。インデックスと高速化は計測が無効でも有効。

作業ディレクトリの `saberbb_perf.jsonl` に「試合進行」の実行ごとに1行のJSONを追記する。年度を途中から再開した場合は今回の処理分だけを記録し、振替試合も含める。CLIの `--process` と `--analysis` は指定した節数全体で1行になり、season は null。ファイルに書けない場合は標準エラーに出力する。試合結果や選手名は含まない。

- ok は正常終了、rounds は処理した節数、games は雨天中止を除く試合計算数、batches は同時に計算したグループ数。失敗時は着手した分を含む。
- elapsed_ms は全体の経過時間。年度間の比較には elapsed_ms を games で割った1試合あたりの時間を使う。games が0の行と失敗した行は除外する。
- wall_ms は実際の経過時間の内訳。各値を elapsed_ms で割ると時間の割合になる。実行しなかった項目は省略する。

| wall_ms の項目 | 対象 |
|---|---|
| schedule | 年度の未消化日程確認 |
| prepare | 次節の選択、年度切替時の成長・入退団 |
| round_load | 設定、対戦カード、選手の読み込み |
| weather | 天候確定、雨天振替とコミット |
| play | 試合前の準備、試合計算、全ワーカーの終了待ち |
| write_game | 一球記録、出場・守備・走塁等の書き込み |
| stats | 疲労・負傷履歴、勝敗投手、各成績キャッシュの更新 |
| commit | 試合結果のトランザクションのコミット |
| cursor | 節の更新 |
| other | その他の処理 |

worker_ms は play の中で各試合にかかった時間の累計。registration は一軍登録や起用のための実績取得、history は投手運用・疲労・直近成績の取得、lineup は調子・負傷・選手入れ替え等の準備、simulation はベンチ編成を含む試合計算。並列時は時間が重なるので wall_ms に加算しない。CPU時間ではなく待ち時間を含み、スレッド作成や試合後の負傷抽選などは個別に集計しない。

## 長期セーブの比較

負傷判定の履歴取得を分離した版では、worker_ms.injury_history が負傷履歴と直近365日の投手・野手の負荷取得を表す。負傷判定が無効な試合や練習試合では省略される。旧版の lineup と比較するときは、新版の lineup と injury_history を足して games で割る。実際の短縮時間は elapsed_ms / games で比較する。

既存セーブでも起動時に game_actual_date_seq インデックスを自動作成する。長期セーブのまま次の年度を進めれば、履歴が多い場合の処理時間を確認できる。同条件の比較には同一のセーブのコピーで並列数とビルド設定を揃える。ログは追記式なので前回分との境目を確認する。

## 試合前後の内訳

`history_ms` は `worker_ms.history` の内訳、`stats_ms` は `wall_ms.stats` の内訳。単位はミリ秒。総時間に再加算しない。実行されない項目は省略する。各値を games で割ると1試合あたりの時間になる。

| history_ms | 対象 |
|---|---|
| batting_reference | 打撃タイミング補正の基準値 |
| bullpen / pitcher_roles | 中継ぎ登板履歴 / 投手の役割 |
| pitcher_loads / pitching_stats | 投手の負荷 / 年度成績 |
| position_fatigue / batting_form | 野手疲労 / 直近の打撃成績 |

| stats_ms | 対象 |
|---|---|
| pitcher_workload / bullpen | 投手負荷 / 中継ぎ記録 |
| position_workload / injuries | 野手負荷 / 負傷記録 |
| decisions | 勝敗・セーブ等の投手記録 |
| cache_setup | スキーマ、既存記録、キャッシュ状態の確認 |
| cache_fill / cache_history | 新規試合の成績キャッシュ作成 / 履歴追加 |
| cache_replace | 既存試合の置換やキャッシュ未準備時の再集計 |
| cache_team / cache_fielding | チーム成績 / 守備成績 |

## 同じセーブで並列数を比較する

アプリを閉じ、未消化の節があるセーブを指定する。Windows コマンドプロンプトで次を実行する。Python 3 の標準ライブラリのみ使用する。

```cmd
set "SABERBB_DB=C:\path\to\saberbb.db"
cargo build --release --bin saberbb
python tools/diagnostics/compare_workers.py --rounds 5 --repeat 3 > workers.json
```

比較スクリプトは元のDBを読み取り専用で開き、SQLiteの同一スナップショットから毎回一時DBを作る。作業領域にはDB一つ分と試合の追加・更新に必要な空き容量を確保する。各試行の終了時にコピーを削除する。コピー時間は計測外。試合用シードはコピー上のみ変更し、同じ反復内で共通にする。年度切替や天候などによって試合数が変わる場合は games も確認する。通常時の比較にはシーズン途中のセーブを推奨する。

並列上限は3、6、9の順で、反復ごとに先頭を入れ替える。既定は5節、1反復。6チームの日程なら `--include-lower` で1、2も比較できる。未消化節数が少ない場合は `--rounds` を減らす。CLIの `--process 5 --workers 9` は保存済みの設定や環境変数より優先され、その実行だけに適用される。CLIを直接実行すると指定したDBの試合が進む。

`workers.json` の median_ms_per_game は並列上限別の1試合平均経過時間の中央値、speedup_vs_3 は並列数3を基準にした速度比。runs に各試行の計測ログを収録する。worker_limit は並列上限、max_batch_games は雨天中止を除いて一度に処理した最大試合数。同日・同じ試合順でチームが重複しない試合だけをまとめるため、1節9試合でも3日間に分かれていれば1日3試合が上限になる。

# moyai

複数の Fedora PC のディスクを束ねて、全 PC から同じ共有ストレージ（`/mnt/pool`）として使うためのツールです。mergerfs（複数のディレクトリを 1 つに見せるファイルシステム）と NFSv4（ほかの PC のディスクをマウントする仕組み）を使います。

## 構成

```
PC-A: /srv/disk ─┐
PC-B: /srv/disk ─┼─ 各 PC が他の全 PC のディスクを NFSv4 でマウントし、
PC-C: /srv/disk ─┘   自分のディスクと合わせて mergerfs で /mnt/pool に束ねる
PC-D: （提供なし）    PC-A〜C のディスクをマウントして /mnt/pool に束ねる（使うだけ）
```

- 全 PC が対等で、まとめ役はいません。1 台が止まっても、残りの PC で使い続けられます。
- 新しいファイルやディレクトリは、親ディレクトリがあるディスクのうち空きが最も多い所に作られます。そのため、最上位に作ったディレクトリ（プロジェクト）単位で 1 台のディスクにまとまります。
- 各ディスクの中身は普通のファイルです（`/srv/disk/pool-data/`）。
- 参加する PC の追加と削除・LAN の範囲・空きの下限は、どれか 1 台の Web 画面から変えると全 PC に反映されます。

## 使う前に整えること

- 各 PC の **IP アドレスを固定** してください（ルーターの DHCP 予約など）。
- 全 PC で、同じユーザーの **UID を一致** させてください（`id -u` で確認します）。一致していないと、ファイルの権限が合いません。
- 全 PC の **moyai のバージョンを一致** させてください。形式が違うバージョンの間では、設定を変えられません。
- **信頼できる LAN** で使ってください。NFS は認証なしで、参加している PC の IP に公開します（`no_root_squash`）。Web 画面にも認証はありません。
- 共有に使うディレクトリ（既定は `/srv/disk`）を各 PC に用意します。大きいディスクをここにマウントしておくのがおすすめです。

## 入れる・更新する

[Releases](https://github.com/perorin0418/moyai/releases) にある、その PC の Fedora とアーキテクチャに合う RPM の URL を指定します。入れるときも更新するときも同じコマンドです。

```bash
sudo dnf install <RPM の URL>
```

更新すると常駐プロセス（`moyai.service`）は再起動し、共有ストレージはマウントしたままです。全 PC を同じバージョンにしてください。

mergerfs は Fedora の公式リポジトリに無いので、`moyai install`・`moyai join` が、公式の GitHub Releases（無ければ moyai の Releases）から入れます。

## 始める

### 1 台目

`/etc/moyai/moyai.toml` を書きます。

```toml
lan_range = "192.168.1.0/24"                  # 接続を許可する範囲（必須）
storage = ["192.168.1.10", "192.168.1.11"]    # ディスクを提供する PC
clients = []                                   # 使うだけの PC

# 以下は省略できます（install では、省くと次の値になります）
disk_dir = "/srv/disk"          # 共有に提供するディレクトリ
pool_dir = "/mnt/pool"          # 共有ストレージのマウント先
branch_dir = "/mnt/branches"    # ほかの PC のディスクのマウント先
min_free = "20G"                # 空きがこれ未満のディスクには新しいファイルを置かない
# mergerfs_version = "2.41.1"  # 指定しなければ新しいものを入れる（2.41.0 以上）
```

```bash
sudo moyai install

# どれか 1 台で 1 回、使うユーザーに書き込み権限を与える
sudo chown <ユーザー>:<グループ> /mnt/pool
```

この PC の IP が 1 つに決まらないときは `--self <IP>`、別の設定ファイルを使うときは `--config <パス>` を付けます。

`/mnt/pool` は root の所有で作られるので、`chown` をしないと一般ユーザーは書き込めません。後から参加した PC のディスクの `pool-data` も root の所有なので、そのディスクに最初に置くファイルが権限で失敗するときは、その PC で `sudo chown <ユーザー>:<グループ> /srv/disk/pool-data` を実行してください。

### 2 台目以降

1. 参加している PC の Web 画面で、追加する PC の IP と役割を入れて追加します（参加待ちになります）。
2. 追加する PC で moyai を入れ、次を実行します。

```bash
sudo moyai join <参加中の PC の IP>
```

`join` が「参加できたかをまだ確認できていません」で終わったときは、常駐プロセスが相手の応答を待って確認を続けます（再起動しても続けます）。相手が復旧しないときは、`sudo moyai uninstall` で中止できます。置いたものを取り除きます。

## Web 画面

ブラウザーで `http://<PC の IP アドレス>:8740/` を開きます。**IP アドレスの URL で開いてください。** PC の名前で開いた画面からは、設定を変えられません。

- 参加する PC の接続の状態・容量・空き、設定が全 PC で一致しているかを確認できます。画面は自動では更新しないので、「再読み込み」を押します。
- 参加する PC の追加と削除・LAN の範囲・空きの下限を変えられます。変更は、参加済みの全 PC が起動しているときだけ反映します。失敗した PC があれば、全 PC を変更前に戻します。

パスと mergerfs のバージョンは、1 台で `/etc/moyai/moyai.toml` を書き換えて、`sudo moyai apply` で全 PC に配ります（ファイルの `revision` の行は、書き換えないでください）。`apply` では、省いた項目は今の値のままです（`mergerfs_version` の指定をやめるときは `mergerfs_version = ""` と書きます）。PC の削除は Web 画面で行います。

## コマンド

| コマンド | すること |
|---|---|
| `sudo moyai install [--config <パス>] [--self <IP>] [--fresh]` | 最初の 1 台を作る。`--fresh` は、前の参加の記録を捨てて作り直す |
| `sudo moyai join <IP> [--self <IP>]` | 参加待ちの PC を参加させる。`uninstall` した PC が元の仲間に戻るときにも使う |
| `sudo moyai apply [--config <パス>]` | 書き換えた設定ファイルを全 PC に配る |
| `moyai status` | PC の状態と、設定の状態を表示する |
| `sudo moyai uninstall` | moyai が置いたマウント・公開・ファイアウォールの規則を取り除く。データと `/etc/moyai` は残す。確認を続けている `join` は中止する |

RPM を削除する（`dnf remove moyai`）前に、`sudo moyai uninstall` を実行してください。mergerfs は残るので、不要なら `sudo dnf remove mergerfs` で削除します。

`setup-pool.sh` で作った環境から移るときは、先に全 PC で `sudo ./setup-pool.sh uninstall` を実行してください（`/srv/disk/pool-data` のデータは、そのまま使えます）。

## PC が止まったとき

- PC の電源やネットワークが切れると、ほかの PC は 5 秒ごとの確認で気づき、そのディスクを切り離します。戻れば自動で再マウントします。
- NFS のサービスだけが停止して PC は応答する場合など、切り離しより先にファイルを操作すると、操作が **最大 60 秒** 待たされ、エラーになることがあります。

## 作られるもの

| 種類 | 場所 |
|---|---|
| 設定ファイルと記録 | `/etc/moyai/` |
| NFS の公開設定 | `/etc/exports.d/moyai.exports` |
| ほかの PC のディスクのマウント | `/mnt/branches/<IP>`（systemd の mount ユニット） |
| 共有ストレージ | `/mnt/pool`（systemd の mount ユニット、mergerfs） |
| 常駐プロセス | `moyai.service`（監視・同期・Web 画面） |
| ファイアウォール | firewalld で、LAN の範囲からの NFS と 8740 番を許可 |

## 注意

- **複製はありません。** ディスクが壊れると、そのディスクにあったデータは失われます。大事なデータは別にバックアップしてください。
- **同じ git リポジトリを複数の PC で同時に操作しないでください。** 作業を分けるときは、PC ごとに `git worktree` や clone を分けます。

## 対応環境と確認の状況

対象の環境は、Fedora 44・45 の x86_64 と、Fedora 45 の aarch64 です。Fedora 44 の aarch64 は確認していません。

このバージョンの自動テストは、OS のコマンド・時計・ネットワークを偽物に差し替えて実行しています。本物の mergerfs を使う環境テスト（`tests/environment.rs`）と RPM の作成・インストール・更新は、Fedora 44・45 の x86_64 のコンテナで確認しました。実機の PC では、まだ確認していません。

実機 2 台で測った待ち時間（PC を止めてから、共有ストレージの操作が再開するまで）は、**未測定** です。

## 開発

```bash
cargo test
# root・/dev/fuse・mergerfs がある Fedora で、本物の mergerfs の挙動を確認する
cargo test --test environment -- --include-ignored
# Web 画面の見本の HTML を書き出す
MOYAI_SCREENS=/tmp/moyai-screens cargo test --test feat_0007_status screens
```

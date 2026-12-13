# 用 iPhone 捷徑和 Siri 控制 Slipmat

捷徑的名稱就是 Siri 的指令：把捷徑命名為「電腦下一首」，之後說「嘿 Siri，電腦下一首」就會執行。

> **名稱要加前綴。** 「下一首」「暫停」這類說法會被 iPhone 自己的音樂播放器搶走，所以每個捷徑都用「電腦」開頭。

## 準備（電腦端，只做一次）

```bash
make install
echo remote=on >> ~/.config/slipmat/slipmatd.ini
# 從系統匣選「結束」，再重新打開 Slipmat，讓 daemon 讀到新設定
slipmat-remote --show-token     # 印出密碼，下面寫成 <TOKEN>
hostname                         # 主機名稱，下面寫成 <HOST>
```

- 手機上的網址是 `http://<HOST>.local:7789`（需要 Avahi），或直接用電腦的區網 IP，例如 `http://192.168.1.20:7789`。
- 如果有開防火牆，要放行 TCP 7789：
  - firewalld：`sudo firewall-cmd --add-port=7789/tcp --permanent && sudo firewall-cmd --reload`
  - ufw：`sudo ufw allow from 192.168.0.0/16 to any port 7789 proto tcp`

## 共用的一步：「取得 URL 的內容」

每個捷徑都用到同一個動作，**做好第一個之後，其他的用「複製捷徑」再改網址最快**。

- **URL**：`http://<HOST>:7789/v1/…`
- **方法**：依各捷徑的說明選 `GET` 或 `POST`
- **標頭**：新增一個，鍵填 `Authorization`，值填 `Bearer <TOKEN>`（Bearer 後面有一個空格）
- **要求本文**：選「JSON」，需要時再新增欄位

捷徑最後兩步固定是：

- **取得字典值**：鍵填 `speech`，字典選「URL 的內容」
- **朗讀文字**：朗讀上一步的「字典值」

下面把這兩步簡稱為「**朗讀 speech**」。

> 第一次執行時 iOS 會問「允許『捷徑』尋找區域網路上的裝置」，一定要按**允許**。否則所有請求都會無聲失敗。

---

## 1. 電腦在播什麼

1. 取得 URL 的內容：`GET` `/v1/status`
2. 朗讀 speech → 例如「正在播放周杰倫的晴天，第 3 首，共 12 首」

想同時看到封面，再接三步：

3. 取得 URL 的內容：`GET` `/v1/artwork`（一樣要加標頭）
4. **顯示結果**：選上一步的「URL 的內容」（用 Siri 執行時，封面會顯示在 Siri 畫面上）

## 2. 電腦下一首／電腦上一首／電腦暫停／電腦繼續

每個都是同樣兩步，只有網址不同：

| 捷徑名稱 | 方法 | 網址 |
| --- | --- | --- |
| 電腦下一首 | POST | `/v1/next` |
| 電腦上一首 | POST | `/v1/previous` |
| 電腦暫停 | POST | `/v1/pause` |
| 電腦繼續 | POST | `/v1/play` |
| 電腦播放暫停 | POST | `/v1/toggle` |

1. 取得 URL 的內容（如上表）
2. 朗讀 speech → 例如「下一首：林俊傑的江南」

## 3. 電腦播放（用說的點歌）

1. **詢問輸入內容**：提示填「要播什麼？」
2. 取得 URL 的內容：`POST` `/v1/play/search`，要求本文 JSON 新增「文字」欄位：鍵 `q`，值選「提供的輸入」
3. 朗讀 speech

用法：「嘿 Siri，電腦播放」→「要播什麼？」→ 說出想聽的內容：

- 「周杰倫 晴天」→ 播放這首歌，其餘搜尋結果排在後面
- 「專輯 范特西」→ 播放整張專輯
- 「歌單 周杰倫代表作」→ 播放歌單
- 「歌手 五月天」→ 隨機播放五月天的歌

## 4. 電腦找歌（列出結果、有封面、自己挑）

1. **詢問輸入內容**：提示填「搜尋什麼？」
2. **URL 編碼**：編碼「提供的輸入」
3. **文字**：`http://<HOST>:7789/v1/search?type=songs&format=vcard&q=` 後面接上一步的「編碼結果」
4. 取得 URL 的內容：`GET`，URL 選上一步的「文字」
5. **設定名稱**：把「URL 的內容」命名為 `結果.vcf`
6. **從輸入取得聯絡人**（英文版叫 Get Contacts from Input）：輸入選「已重新命名的項目」
7. **從列表中選擇**：選「聯絡人」。這時每一列都會顯示封面、歌名和歌手
8. **取得聯絡人的詳細資訊**：選「備忘錄」
9. 取得 URL 的內容：`POST` `/v1/play/pick`，JSON 欄位：鍵 `id`，值選「備忘錄」
10. 朗讀 speech

- 把 `type=songs` 拿掉，結果會同時包含專輯、歌手和歌單，選到的話會直接播整張或整份。
- 在網址加上 `&scope=library`，就只搜你自己的資料庫。

**不需要封面的簡單版：**

1. 詢問輸入內容 → 2. URL 編碼 → 3. 文字 `…/v1/search?type=songs&q=` + 編碼結果
4. 取得 URL 的內容（GET）
5. 取得字典值：鍵 `choices`
6. 從列表中選擇：選「字典值」（列出的是「歌名 — 歌手」）
7. 取得字典值：鍵選「選中的項目」，字典選第 5 步的「字典值」
8. 取得 URL 的內容：`POST` `/v1/play/pick`，JSON：`id` = 上一步的「字典值」
9. 朗讀 speech

## 5. 電腦播放佇列（從佇列挑一首）

1. 取得 URL 的內容：`GET` `/v1/queue`
2. 取得字典值：鍵 `choices`
3. 從列表中選擇：選「字典值」（正在播的那首前面有 ▶）
4. 取得字典值：鍵選「選中的項目」，字典選第 2 步的「字典值」
5. 取得 URL 的內容：`POST` `/v1/queue/jump`，JSON 新增「**數字**」欄位：鍵 `index`，值選上一步的「字典值」
6. 朗讀 speech

## 6. 播放模式和音量

都是「取得 URL 的內容（POST）」加上「朗讀 speech」：

| 捷徑名稱 | 網址 | JSON 欄位 |
| --- | --- | --- |
| 電腦隨機播放 | `/v1/mode` | `shuffle` = `toggle`（文字） |
| 電腦重複播放 | `/v1/mode` | `repeat` = `next`（依序切換：關 → 全部 → 單曲） |
| 電腦單曲重複 | `/v1/mode` | `repeat` = `one` |
| 電腦自動播放 | `/v1/mode` | `autoplay` = `toggle` |
| 電腦大聲一點 | `/v1/volume` | `change` = `10`（數字） |
| 電腦小聲一點 | `/v1/volume` | `change` = `-10`（數字） |
| 電腦音量 | `/v1/volume` | `percent` = 「詢問輸入內容」的結果（數字） |

模式捷徑會唸出結果，例如「隨機播放開，重複全部，自動播放關」。

## 出問題時

- **Siri 說「遙控密碼不對」**：檢查標頭是不是 `Authorization`，值是不是 `Bearer <TOKEN>`。
- **Siri 說「連不上電腦上的 Slipmat」**：電腦端的 daemon 沒在跑。打開 Slipmat 就好。
- **什麼都沒發生、也沒有錯誤**：多半是 iOS 的區域網路權限沒有允許（設定 → 隱私權與安全性 → 區域網路 → 捷徑），或是防火牆擋住了 7789 埠。
- **在電腦上測試：**

  ```bash
  T=$(slipmat-remote --show-token)
  curl -s -H "Authorization: Bearer $T" localhost:7789/v1/status
  ```

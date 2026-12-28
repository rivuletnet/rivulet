# Naive 的 HTTP/2 层：官方客户端的行为规格

状态：**已定**（实现 Naive 客户端 HTTP/2 层的规格）。更新：2026-11-27。

这是官方 naive 客户端 `v154.0.8037.49-5`（源码提交 `d04efe1ea4477c2db24a7d0e2f068b3bee931e45`）在 HTTP/2 和 naive 协议层的实际行为，由 `rivulet-conformance h2` 在 Linux arm64 上采集：11 个场景、各 3 次独立进程，共 36 条会话、54 个 CONNECT、7 万多帧。每条行为都标出了 naiveproxy 源码的位置。上游更新时，用同一个工具重新采集，和本文对比。

采集工具的用法见 `tools/conformance/src/h2/`。

## 对实现的直接影响

- **HTTP/2 帧层要自己实现，不能用 `h2` crate。** HEADERS 带优先级和特定权重、关闭用的 DATA 帧做 HTTP/2 填充、SETTINGS 的顺序、WINDOW_UPDATE 的阈值，`h2` 都控制不了。`tools/conformance/src/h2/frame.rs` 可以作为起点。不需要模仿浏览器的地方（比如 DoH）仍然可以用 `h2`。
- **冷连接先发一个浏览器式的 GET**，完成后才建隧道；热连接上 GET 和 CONNECT 可以同时调度。
- **Fast Open 依赖协商缓存**：同一节点第一次连接时等 200 再发数据，协商结果缓存后，后续连接（包括 GOAWAY 后的新连接）不等 200。
- 时间参数：会话空闲回收约 60 秒（每分钟检查一次）；隧道 600 秒无写入关闭（严格大于）；连接 1800 秒轮换；距上次接收超过 10 秒再发送 HEADERS 或 DATA 前先发 PING。


## 前言、SETTINGS 和 PING

所有 H2 会话都以 24 字节 `PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n` 开始。其后客户端前两帧的每个字节相同。第一帧头为 `00 00 18 04 00 00 00 00 00`，载荷是以下四个 6 字节设置项。第二帧完整字节为 `00 00 04 08 00 00 00 00 00 07 ff 00 01`，把连接接收窗口从 65,535 提到 134,217,728。独立 PRIORITY 帧（类型 2）计数为零。[会话前言与初始帧][initial]、[Chromium 默认设置][defaults]、[naive 的窗口覆盖][override]

| 次序 | 标识符 | 值 | 线上字节 |
| --- | --- | ---: | --- |
| 1 | HEADER_TABLE_SIZE | 65,536 | `00 01 00 01 00 00` |
| 2 | ENABLE_PUSH | 0 | `00 02 00 00 00 00` |
| 3 | INITIAL_WINDOW_SIZE | 67,108,864 | `00 04 04 00 00 00` |
| 4 | MAX_HEADER_LIST_SIZE | 262,144 | `00 06 00 04 00 00` |

嵌在有内存上限的进程里（iOS 的网络扩展）时，Rivulet 把 INITIAL_WINDOW_SIZE 改为 2,097,152、连接窗口改为 4,194,304，前言的其他字节不变。

客户端收到服务端 SETTINGS 后排入高优先级 ACK。36 条会话各有一次 ACK，服务端发 SETTINGS 至收到 ACK 的间隔为 38–1,772 µs。其帧固定为 `00 00 00 04 01 00 00 00 00`。所有会话的第三个客户端帧都是流 1 的 GET。ACK 在 GET 后到达，有时新会话上的 CONNECT 也会先于 ACK。不同方向的帧不可据此推导固定的往返时延。[SETTINGS ACK][ack]

`single` 三次都对服务端的 8 字节 `726976756c657421` 回相同载荷的 PING，标志 `01`、流 0，端点记录间隔分别为 1,770、99、70 µs。`idle` 的三次 16 秒静默中均无主动 PING。应用恢复写入时，DATA 前有流 0、标志 `00` 的 PING，载荷为 `0000000000000001`。源码在准备 HEADERS 或非空 DATA 时检查距最后一次接收是否已超过 10 秒，并检查是否已有 PING 待确认。[发送触发点][ping-trigger]、[主动 PING][ping]、[阈值][thresholds]、[收到 PING][ping-reply]

## 流控、并发和关闭连接

客户端按消费的 DATA 字节累计回收额度，包含 Naive 数据封装。每级独立判断。流的累计量严格大于 32 MiB、连接的累计量严格大于 64 MiB，或在消费时距上次更新已满 5 秒，即发送累计量并清零。`bulk` 中服务端发给客户端的窗口设置只约束上传方向。下表是每轮客户端在初始增量之后发出的三个 WINDOW_UPDATE。[流窗口][stream-window]、[连接窗口][conn-window]、[时间阈值][thresholds]

| 轮次 | 流 3 第一次 | 连接第一次 | 流 3 第二次 |
| --- | ---: | ---: | ---: |
| 1 | 33,555,391 | 67,109,849 | 33,554,458 |
| 2 | 33,555,502 | 67,109,934 | 33,554,468 |
| 3 | 33,555,715 | 67,110,094 | 33,554,468 |

三轮均出现两次流级更新和一次连接级更新。触发时最后一块数据的大小影响实际增量。哪些更新出现、由哪个条件触发取决于吞吐：上表三轮的 `bulk` 都在 5 秒内收完前 32 MiB，在负载高的虚拟机里整个传输要 8–12 秒，官方客户端的连接级更新就在 5.01 秒由计时器触发（约 40 MB，不到半个窗口）。所以对比工具不比更新的序列，只查两件事：每个更新要么超过半个窗口，要么距同一级上次更新（流从创建算起，连接从前言里的那次算起）至少 4.5 秒（5 秒减去录制的延迟余量）；流和连接两级都发过更新。`idle` 中恢复回显后，连接和流各自发出相等的小增量，三轮分别是 519、516、522。静默期间没有周期性 WINDOW_UPDATE。[消费与更新][stream-window]

- 流 ID 从 1 开始，每次加 2，GET 与 CONNECT 共用序列。服务端对前导 GET 返回空的 200 并结束流。在 `concurrent` 中三次均只有一个 TLS 连接，GET 使用 1、5、9，CONNECT 使用 3、7、11。两个 CONNECT 存活时第三个请求排队，第一条释放后才出现流 9 和 11，流 7 仍可回显。单连接的累计请求数可超过最大并发流数。源码初始并发上限为 100，收到 SETTINGS 后取对端声明值与 256 中的较小值。[ID 分配][stream-id]、[初始上限][initial-limit]、[流创建与排队][queue]、[设置上限][max-streams]
- 本组实验固定代理端点、认证和默认并发 1，连续及并行 CONNECT 均复用可用会话。源码按代理主机和端口、代理链、会话用途、隐私模式、网络隔离键等选择会话，HTTPS 代理查找时关闭基于 IP 的跨主机合并。默认桌面端隧道轮换期限为 1,800 秒。后续接入触发检查，过期可换隔离键。这一时限来自源码。[会话查找][pool]、[键字段][key]、[轮换][rotate]、[默认期限][timeouts]
- `goaway` 三次都在旧流 3 的首笔回显之后收到 `00 00 08 07 00 00 00 00 00 00 00 00 03 00 00 00 00`（最后接受 3，NO_ERROR）。旧流在此后仍两次通过回显，新 CONNECT 在另一条 H2 会话的流 3 完成，继续使用已知 padding 类型。源码收到 GOAWAY 后将会话从可复用集合中移除，并按最后接受的流 ID 排空。[处理 GOAWAY][goaway]
- **竞速连接**：`goaway` 三轮在 GOAWAY 之后都有两条 TLS 连接，相隔 1–2 ms 发起：先发起的那条承载新的 GET（流 1）和 CONNECT（流 3），另一条完成 TLS 后客户端立即关闭（只发了 ChangeCipherSpec 和 Finished 两个记录，没有 close_notify，H2 前言字节数为零，TCP 以 FIN 结束）。来源是 Chromium 的连接任务，不是 GOAWAY 专门的逻辑：
  - 同一时隙里的后续连接（第一条之后、时隙未到期）由 `DoAcceptComplete` 先调 `PreambleGetter::StartOne()` 发一个 GET，再进入 `DoConnect` 发 CONNECT。两者各是一个独立的 `HttpProxyConnectJob`（目标分别是 `preamble:<序号>` 和真正的目标，属于不同的连接组）。[前导调度][rotate]
  - 每个任务开始时查有没有可用的到代理的 H2 会话（`DoTransportConnect` 里的 `FindAvailableSession`），有就直接开流；没有就自己建一条 TCP+TLS 连接。[连接任务][connect-job]
  - 自己的 TLS 完成后再查一次（`DoSpdyProxyCreateStream`）：别的任务已经在它握手期间建好会话，就丢掉自己的连接（`nested_connect_job_.reset()`），在那个会话上开流；否则用自己的连接建会话。所以 CONNECT 要等自己那条连接握完手才发出，实测它在胜出会话上出现的时刻就是落败连接完成 TLS 的时刻。[建流][create-stream]
  - 冷时隙（第一条连接、时隙到期后的第一条）不会这样：`DoPreamble` 等 GET 读完才进入 `DoConnect`，此间 accept 循环停住，不接受新连接，所以只有一个任务需要建连接。
  - 因此凡是"时隙未到期、但没有可用会话"时到来的连接都会竞速：GOAWAY 之后、会话因错误或服务端关闭而断开后、会话被每分钟的清理关掉之后。没有可用会话期间同时到来多条连接时，每条各有一个 GET 任务和一个 CONNECT 任务，各自建连接，最先就绪的那条之外都在 TLS 后丢弃。本组场景里只有 `goaway` 走到这条路径。竞速本身也看时序：官方的 GET 任务在接受应用连接时就开始，CONNECT 任务要等读完 SOCKS 请求；GET 那条的 TLS 若在 CONNECT 任务开始前就完成了，CONNECT 直接用它的会话，不再建连接。在 x86_64 虚拟机上 GET 的 TLS 约 1.4 ms、CONNECT 在 SOCKS 请求后约 0.7 ms 才拨号，多数时候仍竞速，偶尔整轮都不竞速；Rivulet 的两个请求都在 SOCKS 握手之后才开始，总是竞速。对比工具因此允许官方各轮都没有、Rivulet 却有的落败连接，前提是它在被竞速的连接完成 TLS 之前发起、在那条连接的第一个请求之后关闭、只发了 ChangeCipherSpec 和 Finished；反过来官方竞速了而 Rivulet 没有，仍算差异。驱动为此记下 GOAWAY 后新隧道发出 SOCKS 请求的时刻（`socks_request_sent`）。
- `idle` 在第 16 秒主动结束应用后，三轮都在从场景启动算起 约 60.039 秒收到 TLS 端 EOF，约合空会话静默 43.9 秒。清理器从进程启动起每分钟检查一次，检查末尾关闭当前空闲会话。`dormant` 保持应用流打开，首字节回显后分别静默 659.978、659.963、659.986 秒才读到 SOCKS EOF。期间没有 PING。三次都收到客户端的空 DATA/FIN、CANCEL 和 TLS 端 EOF，随后驱动才停止进程。Linux 默认活跃隧道无写入超时为 600 秒，按严格大于判定。这三次在第十一个清理周期触发。[检查周期][cleanup-period]、[清理器][cleanup]、[默认期限][timeouts]

## CONNECT、Fast Open 与 padding

根页面 GET 的 HEADERS 标志为 `25`（十六进制），优先级字段为 `80 00 00 00 ff`，即独占、依赖根、权重 256。其头部顺序是 `:method`、`:authority`、`:scheme`、`:path`，再接浏览器普通头部。样例完整保留 Linux 平台、Chromium 154 的取值。GET 完成后冷连接才进入 CONNECT，热连接可同时调度新的 GET 和 CONNECT。[前导请求][preamble]、[前导调度][rotate]

每个 CONNECT 的 HEADERS 标志为 `24`（END_HEADERS | PRIORITY）。H2 PADDED 和 END_STREAM 位都为 0，优先级占 5 字节，最高位为 1，最后的权重字节是 `92`（有效权重 147）。样例为 `80 00 00 00 92`。并发及热流上还看到父流 ID 为 1、3、5、7。父流由 Chromium 的规则决定：新流依赖仍然打开的流里、优先级不低于自己的最低那一档中最新的一个，没有就依赖根；流在客户端关闭时（两个方向都结束，收到对端 END_STREAM 即算）离开依赖图。[依赖规则][deps] 所以父流取决于时序：热时隙里官方在接受应用连接时就发 GET（`StartOne`），读完 SOCKS 请求才发 CONNECT；回环上的服务端立即回空的 200，快的机器（x86_64）上 CONNECT 发出前 GET 已经关闭，CONNECT 依赖根（`80 00 00 00 92`），慢一些的（arm64 虚拟机）上 GET 还开着，依赖它（`80 00 00 05 92`）。Rivulet 的规则相同，但 SOCKS 握手在入站做完才轮到出站，GET 和 CONNECT 前后紧挨着发，几乎总是依赖 GET。对比工具因此按规则检查父流：把录制里服务端已经结束、但结束不到 100 ms 的流当作"客户端可能还开着、也可能已关"，只要某种取舍下规则给出的父流和实际的一致就算符合；独占位和权重照原样比。所有样本解码后的字段数和次序一致。提交样例中流 3 的 HEADERS 载荷为 93 字节，扣除优先级字段后是 88 字节 HPACK 块。下表给出它的完整解码结果，端口来自该样例的回环回显监听器。[CONNECT 构造][connect]、[转换伪头部][pseudo]、[优先级树][priority]、[认证缓存][auth]

| 次序 | 名 | 样例值 |
| --- | --- | --- |
| 1 | `:method` | `CONNECT` |
| 2 | `:authority` | `127.0.0.1:34129` |
| 3 | `padding` | `"<!<##+(!<"?&>!(XXXXX` |
| 4 | `padding-type-request` | `1, 0`（逗号后一个 ASCII 空格） |
| 5 | `proxy-authorization` | `Basic dXNlcjp0ZXN0`（对应固定测试值 `user:test`） |

- padding 头在所有协商方式下都存在。源码等概率选择总长 16–32，实测最短和最长分别为 16、32。前 16 位依次取一个随机 64 位数的低 4 位并右移，查表输出 16 种 ASCII 字节之一，按表序为 `21 22 23 24 26 27 28 29 2a 2b 2c 3b 3c 3e 3f 40`。剩余字节均为 `58`（X）。这部分在 HPACK 压缩前就已存在。[请求协商][offer]、[字符选择][alphabet]、[HPACK 哈夫曼表][huffman]
- 服务端统一延迟约 100 ms 发 CONNECT 的 200，SOCKS 请求附带首个应用字节 `2a`。30 个成功的冷 CONNECT 都在 200 后发送首个非空 DATA。21 个复用已知协商结果的 CONNECT 中，即使换到 GOAWAY 后的新 TLS 连接，首个非空 DATA 也都早于 200。例如三轮 GOAWAY 分别早 104.712、105.696、103.702 ms。内部 `fastopen` 标记在生成线上头部前移除。[协商缓存][offer]、[Fast Open 状态机][connect]

| 200 的普通响应头 | 各三轮实测 |
| --- | --- |
| `padding-type-reply: 1` | 双向 variant 1，前八条记录有封装 |
| `padding-type-reply: 0` | 首笔 DATA 直接为应用字节 |
| 仅 `padding: x` | 双向 variant 1 |
| 无协商头 | 双向原始字节 |
| `padding: x` 加 `padding-type-reply: 0` | 双向原始字节，类型头优先 |
| `padding-type-reply: 2` | 三次均无非空 DATA。客户端发送带 H2 填充的空 DATA/FIN 和 CANCEL，SOCKS 应用读到连接复位 |

类型只接受完整的字符串 `0` 或 `1`。无类型头时才检查旧头是否存在，未知类型返回 `ERR_INVALID_RESPONSE`。[协商解析与缓存][negotiation]、[类型解析][type]

- variant 1 每个方向、每条流各自计数。第 1–8 条记录为两字节大端应用长度 N、一字节填充长度 P、N 字节应用数据、P 字节填充。官方发送的填充全部为零，接收器按长度跳过。第 9 条起直接传送应用字节。单流样例的首条以 `00 01 ff 2a` 开头，随后 255 个零。第 9 条是 32 个 `08`。三轮少量回显均跨过该边界。`bulk-1` 的第二条记录 N=65,433、P=100，由四个 16,375 字节的 DATA 和一个 36 字节的 DATA 携带。其余轮次的大记录切分见逐帧记录。[读写计数与封装][padding-socket]、[记录编解码][framer]
- 客户端向代理发送时，输入小于 100 字节，P 在闭区间 [255 − 输入长度, 255] 均匀取整数。其余输入取 [0, 255]。1 字节实测 254–255，32 字节实测 223–255。65536 字节的写缓冲限制一条记录的有效 N 至多为 65536 − 3 − P。源码还会把已编码的 201–1023 字节应用载荷所对应的记录分批写入，每批上限随机取 100–200 字节。`bulk-3` 的第七条记录 N=224、P=65，在两个 DATA 中分别写了 124、168 字节。随机分布来自源码，样本极值只描述本次观测。[发送端选择与分写][padding-socket]、[实际消费长度][framer]
- 应用关闭时，客户端先发无应用内容的 H2 DATA，标志 `09`（PADDED | END_STREAM），再发 RST_STREAM，标志 0，长度 4，错误码 `00 00 00 08`（CANCEL）。DATA 载荷是 H2 的一字节 Pad Length 和对应数量的零，独立于 Naive 记录计数。提交样例为流 3，Pad Length 为 37，DATA 载荷为 38 字节。紧接的 RST 完整字节为 `00 00 04 03 00 00 00 03 00 00 00 08`。连接发送窗口至少有 72 字节时，源码使两帧连同各自帧头的总长随机落在 48–72，故 Pad Length 可为 25–49。本次 54 次关闭均出现这两个客户端帧，实测 Pad Length 的最小值与最大值正是 25 和 49。窗口紧张时源码允许只发 RST，本次窗口充足。[关闭帧构造][reset]

[initial]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2276-L2354
[defaults]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/http/http_network_session.cc#L47-L82
[override]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy_bin.cc#L194-L222
[ack]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L3087-L3116
[ping]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2465-L2476
[thresholds]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.h#L105-L120
[ping-reply]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2860-L2889
[stream-window]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_stream.cc#L240-L291
[conn-window]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L3383-L3422
[stream-id]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2558-L2563
[queue]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L1692-L1718
[max-streams]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2372-L2384
[pool]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy.cc#L324-L337
[key]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session_key.cc#L59-L85
[rotate]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy.cc#L159-L178
[timeouts]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_config.h#L47-L58
[goaway]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L2956-L2996
[connect-job]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/http/http_proxy_connect_job.cc#L501-L533
[create-stream]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/http/http_proxy_connect_job.cc#L676-L718
[cleanup]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy.cc#L351-L374
[preamble]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/preamble_getter.cc#L141-L164
[connect]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_proxy_client_socket.cc#L469-L540
[pseudo]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_http_utils.cc#L199-L225
[priority]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L1078-L1124
[deps]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/http2_priority_dependencies.cc
[auth]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy_bin.cc#L317-L325
[offer]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy_delegate.cc#L25-L76
[alphabet]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/padding_utils.cc#L17-L46
[negotiation]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy_delegate.cc#L116-L175
[type]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_protocol.cc#L24-L32
[padding-socket]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_padding_socket.cc#L19-L262
[framer]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_padding_framer.cc#L28-L123
[reset]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L1910-L1946
[roots]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/cert/internal/system_trust_store.cc#L363-L443
[cleanup-period]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/tools/naive/naive_proxy.cc#L32-L91
[initial-limit]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.h#L79-L84
[huffman]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/third_party/quiche/src/quiche/http2/hpack/hpack_constants.cc#L59-L115
[ping-trigger]: https://github.com/klzgrad/naiveproxy/blob/d04efe1ea4477c2db24a7d0e2f068b3bee931e45/src/net/spdy/spdy_session.cc#L1088-L1208

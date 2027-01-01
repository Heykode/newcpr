# 原生回归基准

在已备好离线依赖的隔离测试容器内，从 `backend/` 显式运行。`quick` 和
`database` 仅使用专用测试库 `CPR_TEST_DATABASE_URL`，创建临时 schema、迁移、
造数后再计时。不要使用业务数据库。驱动仅依赖 Rust 标准库，夹具复用后端锁文件。

```sh
rustc --edition 2024 benchmarks/main.rs -o /tmp/cpr-bench
/tmp/cpr-bench quick 5
/tmp/cpr-bench core 1000
/tmp/cpr-bench database 100
/tmp/cpr-bench request 100
/tmp/cpr-bench soak 100 60
/tmp/cpr-bench compare 100 ../other/backend 4
```

每行 JSON 为一轮一个场景，延迟单位为纳秒。`core` 复用冻结目录和模型映射，
分开采样分配和路由时间；`facts` 与 `hour` 分别读取五分钟和整小时用量并核对总量。
请求使用实际 API、Core、合成 Provider 和内存结算端口，复用回环 HTTP 与 WebSocket
连接，轮流执行 JSON、SSE 和 WS。首帧指首个响应体分块或文本帧，不是生成首 Token。
核对响应身份、成功终态、尝试和结算次数。预热、建连和构建不计入样本。

`compare` 仅比较具备相同夹具的两个可信工作树，交替 A/B、B/A；
`soak` 按秒重复独立批次，不衡量单个进程的长期内存增长。正式比较时应固定机器、
提交、数据和编译模式，设置 `CPR_BENCH_RELEASE=1`。冒烟样本只能验证链路，
不能推算生产吞吐量、真实上游耗时或并发容量。没有插件、stdio 或上游 Key 场景。

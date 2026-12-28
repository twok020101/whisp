import Foundation

/// Starts the Rust engine (`whisp run --serve`) from the app bundle and talks to it over its
/// socket, one JSON object per line. Events go to `onEvent` on the main queue; requests get
/// their reply back as `Any` (whatever JSON the engine sent as `data`).
final class Engine {
    static let dataDir: URL = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("whisp", isDirectory: true)
    static var socketPath: String { dataDir.appendingPathComponent("engine.sock").path }
    static var logURL: URL { dataDir.appendingPathComponent("app-engine.log") }

    var onEvent: (([String: Any]) -> Void)?
    var onConnection: ((Bool) -> Void)?

    private var fd: Int32 = -1
    private var reader: DispatchSourceRead?
    private var buffer = Data()
    private var nextID = 1
    private var pending: [Int: (Result<Any, Error>) -> Void] = [:]
    private var process: Process?
    private var restarts: [Date] = []
    private var stopping = false
    private let queue = DispatchQueue(label: "whisp.engine")

    /// The engine program: the one inside Whisp.app, or (while developing) one on PATH.
    static func executable() -> URL? {
        let bundled = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/whisp")
        if FileManager.default.isExecutableFile(atPath: bundled.path) { return bundled }
        if let env = ProcessInfo.processInfo.environment["WHISP_ENGINE"], FileManager.default.isExecutableFile(atPath: env) {
            return URL(fileURLWithPath: env)
        }
        for p in ["/opt/homebrew/bin/whisp", "/usr/local/bin/whisp"] where FileManager.default.isExecutableFile(atPath: p) {
            return URL(fileURLWithPath: p)
        }
        return nil
    }

    /// PATH as the user's login shell sets it.
    static func loginPath() -> String? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh")
        p.arguments = ["-lc", "printf %s \"$PATH\""]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return nil }
        p.waitUntilExit()
        let s = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
        let extra = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        return s.isEmpty ? extra : s + ":" + extra
    }

    func start() {
        queue.async { self.connectOrLaunch() }
    }

    private func connectOrLaunch() {
        if connect() { return }
        launch()
        // The socket appears a moment after launch.
        for _ in 0..<100 {
            Thread.sleep(forTimeInterval: 0.05)
            if connect() { return }
        }
        NSLog("whisp: engine socket did not appear")
    }

    private func launch() {
        guard let exe = Engine.executable() else {
            NSLog("whisp: no engine program found")
            return
        }
        // For this account only; whisp's engine sees to the folders that are there already.
        try? FileManager.default.createDirectory(at: Engine.dataDir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        // Warnings, and what a crash leaves behind. Each start of the app begins it anew: until 2.9
        // every line of every meeting was added to it, and nothing was ever taken out.
        if restarts.isEmpty || !FileManager.default.fileExists(atPath: Engine.logURL.path) {
            FileManager.default.createFile(atPath: Engine.logURL.path, contents: nil)
        }
        let log = try? FileHandle(forWritingTo: Engine.logURL)
        log?.seekToEndOfFile()
        let p = Process()
        p.executableURL = exe
        p.arguments = ["run", "--serve"]
        var env = ProcessInfo.processInfo.environment
        env["WHISP_APP"] = "1"
        // Apps started from Finder get a bare PATH; the engine needs the user's (npm for
        // updates, claude for the agent).
        if let path = Engine.loginPath() { env["PATH"] = path }
        p.environment = env
        p.standardOutput = log
        p.standardError = log
        p.standardInput = FileHandle.nullDevice
        p.terminationHandler = { [weak self] proc in
            guard let self else { return }
            self.queue.async {
                // An engine a restart already replaced: the new one is not to be touched.
                guard self.process === proc else { return }
                self.process = nil
                if self.stopping { return }
                NSLog("whisp: engine exited (\(proc.terminationStatus))")
                // Start it again, but not in a tight loop.
                let now = Date()
                self.restarts = self.restarts.filter { now.timeIntervalSince($0) < 120 } + [now]
                guard self.restarts.count <= 4 else { return }
                self.queue.asyncAfter(deadline: .now() + Double(self.restarts.count * 2)) { self.connectOrLaunch() }
            }
        }
        do {
            try p.run()
            process = p
        } catch {
            NSLog("whisp: could not start the engine: \(error)")
        }
    }

    private func connect() -> Bool {
        let s = socket(AF_UNIX, SOCK_STREAM, 0)
        guard s >= 0 else { return false }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let path = Engine.socketPath
        let cap = MemoryLayout.size(ofValue: addr.sun_path)
        let ok = path.withCString { cpath -> Bool in
            withUnsafeMutablePointer(to: &addr.sun_path) { ptr -> Bool in
                guard strlen(cpath) < cap else { return false }
                _ = ptr.withMemoryRebound(to: CChar.self, capacity: cap) { strncpy($0, cpath, cap - 1) }
                return true
            }
        }
        guard ok else { close(s); return false }
        let r = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(s, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
        }
        guard r == 0 else { close(s); return false }
        var one: Int32 = 1
        setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        fd = s
        buffer.removeAll()
        let src = DispatchSource.makeReadSource(fileDescriptor: s, queue: queue)
        src.setEventHandler { [weak self] in self?.readAvailable(s, src) }
        src.setCancelHandler { close(s) }
        src.resume()
        reader = src
        DispatchQueue.main.async { self.onConnection?(true) }
        return true
    }

    private func readAvailable(_ s: Int32, _ src: DispatchSourceRead) {
        // A connection replaced by a restart: never read the new socket from its handler, which
        // would block the queue (and every request) until the engine next speaks.
        guard s == fd else {
            src.cancel()
            return
        }
        var chunk = [UInt8](repeating: 0, count: 65536)
        let n = read(fd, &chunk, chunk.count)
        if n <= 0 {
            disconnected()
            return
        }
        buffer.append(contentsOf: chunk[0..<n])
        while let nl = buffer.firstIndex(of: 0x0a) {
            let line = buffer.subdata(in: buffer.startIndex..<nl)
            buffer.removeSubrange(buffer.startIndex...nl)
            guard let obj = try? JSONSerialization.jsonObject(with: line) as? [String: Any] else { continue }
            if obj["event"] as? String == "reply", let id = obj["id"] as? Int, let done = pending.removeValue(forKey: id) {
                let result: Result<Any, Error> = (obj["ok"] as? Bool == true)
                    ? .success(obj["data"] ?? NSNull())
                    : .failure(EngineError(message: obj["error"] as? String ?? "failed"))
                DispatchQueue.main.async { done(result) }
            } else {
                DispatchQueue.main.async { self.onEvent?(obj) }
            }
        }
    }

    private func disconnected() {
        reader?.cancel()
        reader = nil
        fd = -1
        let waiting = pending
        pending.removeAll()
        DispatchQueue.main.async {
            for (_, done) in waiting { done(.failure(EngineError(message: "whisp's engine stopped"))) }
            self.onConnection?(false)
        }
        if !stopping {
            // The process handler restarts a crashed engine; an engine started elsewhere may come back.
            queue.asyncAfter(deadline: .now() + 2) { if self.fd < 0 && self.process == nil { self.connectOrLaunch() } }
        }
    }

    /// Sends a request; `done` runs on the main queue.
    func request(_ cmd: String, _ args: [String: Any] = [:], done: ((Result<Any, Error>) -> Void)? = nil) {
        queue.async { self.send(cmd, args, done: done) }
    }

    /// On `queue` only.
    private func send(_ cmd: String, _ args: [String: Any], done: ((Result<Any, Error>) -> Void)?) {
        do {
            guard self.fd >= 0 else {
                DispatchQueue.main.async { done?(.failure(EngineError(message: "whisp's engine is not running"))) }
                return
            }
            let id = self.nextID
            self.nextID += 1
            // Taken by the request itself: an argument of this name would be lost.
            assert(args["id"] == nil && args["cmd"] == nil)
            var obj = args
            obj["id"] = id
            obj["cmd"] = cmd
            guard var data = try? JSONSerialization.data(withJSONObject: obj) else { return }
            data.append(0x0a)
            if let done { self.pending[id] = done }
            data.withUnsafeBytes { raw in
                var off = 0
                while off < raw.count {
                    let w = write(self.fd, raw.baseAddress! + off, raw.count - off)
                    if w <= 0 { break }
                    off += w
                }
            }
        }
    }

    /// The same, decoding the reply into `T` (JSON keys in snake_case).
    func call<T: Decodable>(_ cmd: String, _ args: [String: Any] = [:], as: T.Type, done: @escaping (Result<T, Error>) -> Void) {
        request(cmd, args) { r in
            done(r.flatMap { any in
                Result {
                    let data = try JSONSerialization.data(withJSONObject: any, options: .fragmentsAllowed)
                    let d = JSONDecoder()
                    d.keyDecodingStrategy = .convertFromSnakeCase
                    return try d.decode(T.self, from: data)
                }
            })
        }
    }

    /// Asks the engine to finish (a meeting in progress writes its notes) and waits a little.
    func stop() {
        stopping = true
        request("quit")
        let p = process
        let deadline = Date().addingTimeInterval(8)
        while let p, p.isRunning, Date() < deadline { Thread.sleep(forTimeInterval: 0.05) }
        if let p, p.isRunning { p.terminate() }
    }

    /// Restarts the engine so changed settings take effect.
    func restart() {
        queue.async {
            self.stopping = true
            self.send("quit", [:], done: nil)
            let p = self.process
            let deadline = Date().addingTimeInterval(8)
            while let p, p.isRunning, Date() < deadline { Thread.sleep(forTimeInterval: 0.05) }
            if let p, p.isRunning { p.terminate() }
            self.process = nil
            Thread.sleep(forTimeInterval: 0.3)
            // Drop the old connection here: its handler cannot run while this holds the queue.
            if self.fd >= 0 {
                self.reader?.cancel()
                self.reader = nil
                self.fd = -1
                let waiting = self.pending
                self.pending.removeAll()
                DispatchQueue.main.async {
                    for (_, done) in waiting { done(.failure(EngineError(message: "whisp's engine stopped"))) }
                }
            }
            self.stopping = false
            self.restarts.removeAll()
            self.connectOrLaunch()
        }
    }
}

struct EngineError: LocalizedError {
    var message: String
    var errorDescription: String? { message }
}

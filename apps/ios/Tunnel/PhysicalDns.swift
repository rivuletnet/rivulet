import dnssd
import Foundation

/// All DNSServiceRefs, including their callbacks and deallocation, live on one queue.
final class PhysicalDns: NetworkDns, @unchecked Sendable {
    private let queue = DispatchQueue(label: "dev.rivulet.physical-dns")
    private var index: UInt32 = 0
    private var requests: [UInt64: Request] = [:]

    /// Also gives up requests when the network changes on the same interface: that is not the
    /// servers' doing.
    func move(to index: UInt32) {
        queue.sync {
            self.index = index
            for request in Array(requests.values) {
                request.end(.cancelled)
            }
        }
    }

    func query(id: UInt64, interface: UInt32, name: String, kind: UInt16, completion: DnsCompletion) {
        queue.async {
            guard interface != 0, self.index == interface else {
                completion.finish(result: .cancelled)
                return
            }
            let request = Request(owner: self, id: id, kind: kind, completion: completion)
            self.requests[id] = request
            let flags = DNSServiceFlags(kDNSServiceFlagsReturnIntermediates | kDNSServiceFlagsTimeout)
            let error = DNSServiceQueryRecord(
                &request.ref, flags, interface, name, kind, UInt16(kDNSServiceClass_IN),
                { _, flags, _, error, owner, type, rrclass, length, data, ttl, context in
                    guard let context else { return }
                    let request = Unmanaged<Request>.fromOpaque(context).takeUnretainedValue()
                    switch error {
                    case DNSServiceErrorType(kDNSServiceErr_NoSuchName): request.end(.nameError)
                    case DNSServiceErrorType(kDNSServiceErr_NoSuchRecord): request.end(.records(records: []))
                    case DNSServiceErrorType(kDNSServiceErr_NoError):
                        guard let owner, rrclass == UInt16(kDNSServiceClass_IN) else { return }
                        guard length == 0 || data != nil else {
                            request.end(.failed(message: "missing DNS record data"))
                            return
                        }
                        let bytes = data.map { Data(bytes: $0, count: Int(length)) } ?? Data()
                        let name = String(cString: owner)
                        let size = name.utf8.count + 12 + bytes.count
                        if let i = request.records.firstIndex(where: { $0.kind == type && $0.name == name && $0.data == bytes }) {
                            request.records.remove(at: i)
                            request.size -= size
                        }
                        if flags & DNSServiceFlags(kDNSServiceFlagsAdd) != 0 {
                            request.records.append(DnsRecord(name: name, kind: type, ttl: ttl, data: bytes))
                            request.size += size
                        }
                        guard request.size <= 65535 else {
                            request.end(.failed(message: "DNS answer too large"))
                            return
                        }
                        if flags & DNSServiceFlags(kDNSServiceFlagsMoreComing) == 0,
                           request.records.contains(where: { $0.kind == request.kind || request.kind == 255 }) {
                            request.end(.records(records: request.records))
                        }
                    default: request.end(.failed(message: "DNSServiceQueryRecord error \(error)"))
                    }
                }, Unmanaged.passUnretained(request).toOpaque())
            guard error == kDNSServiceErr_NoError, let ref = request.ref else {
                // Only a successful call initializes a releasable DNSServiceRef.
                request.ref = nil
                request.end(.failed(message: "DNSServiceQueryRecord error \(error)"))
                return
            }
            let scheduled = DNSServiceSetDispatchQueue(ref, self.queue)
            if scheduled != kDNSServiceErr_NoError {
                request.end(.failed(message: "DNSServiceSetDispatchQueue error \(scheduled)"))
            }
        }
    }

    func cancel(id: UInt64) {
        queue.async { self.requests[id]?.end(nil) }
    }

    private final class Request {
        unowned let owner: PhysicalDns
        let id: UInt64
        let kind: UInt16
        let completion: DnsCompletion
        var ref: DNSServiceRef?
        var records: [DnsRecord] = []
        var size = 0
        init(owner: PhysicalDns, id: UInt64, kind: UInt16, completion: DnsCompletion) {
            self.owner = owner
            self.id = id
            self.kind = kind
            self.completion = completion
        }

        func end(_ result: DnsResult?) {
            if let ref { DNSServiceRefDeallocate(ref); self.ref = nil }
            if let result { completion.finish(result: result) }
            owner.requests.removeValue(forKey: id)
        }
    }
}

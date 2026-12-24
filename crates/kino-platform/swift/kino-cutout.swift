// kino-cutout: finds the subject of each picture with Apple's Vision framework and writes it as a
// matte (white where the subject is, black elsewhere). Nothing leaves the computer and nothing is
// downloaded: the models are part of macOS (--depth and --run read a model file that kino fetched).
//
// Usage: kino-cutout --width <w> --height <h> --engine subject|person [--quality accurate|balanced] [--instances]
//        kino-cutout --engines      (prints which engines this Mac has, as one JSON line)
//        kino-cutout --version
//        kino-cutout --track --width <w> --height <h> --box <x,y,w,h> [--level accurate|fast]
//        kino-cutout --follow --models <folder> --spots <frame,x,y,add|drop,whole|part;...> --width <w> --height <h> [--others]
//        kino-cutout --depth --model <mlpackage> --width <w> --height <h>
//        kino-cutout --drawn --width <w> --height <h>
//        kino-cutout --run --model <mlpackage>
//        kino-cutout --stabilize motion --input <video> [--side 640]
//        kino-cutout --stabilize render --input <video> --output <mp4> --transforms <file> --zoom <z>
//
// --stabilize motion reads a video file itself (AVFoundation, every frame in order) and measures
// how the picture moved from each frame to the next with VNHomographicImageRegistrationRequest at
// `side` pixels on the long side, reduced to a move, a turn and a scale about the picture's center.
// Standard output gets one line a frame, "m x y r s": the move in the file's pixels (Core Image's
// way, y up), the turn in radians and the scale (the first frame's line is "m 0 0 0 1").
// --stabilize render reads the same frames, moves each by its line of the transforms file (the
// same four numbers: the correction kino worked out in backend/cutout/stabilize.mjs), zooms by
// `zoom` about the center (Core Image) and writes H.264 at the file's size and frame times with
// AVAssetWriter. The sound is copied unchanged. It prints {"frames":n} when done.
//
// --depth writes how near each part of a picture is, as w x h half floats a picture (more is
// nearer; the model scales every picture on its own, kino lines them up afterwards). The size must
// be the model's own. The model is compiled once, beside its file.
//
// --drawn says how much each picture looks like an illustration to macOS's own picture classifier:
// one number from 0 to 1 a line.
//
// --run answers with what a model says about square pictures; kino reads the numbers itself
// (crates/kino-agent/src/drawn_finder.rs and drawn_edges.rs). Each request on standard input is the
// side as four bytes (little endian) and then as many pictures of side x side x 4 bytes as the
// model takes at once. The answer is each output of the model, in the order of their names: its
// size in bytes as four bytes, then its half floats. The model runs on the graphics chip. A model
// that takes numbers instead of pictures (crates/kino-agent/src/song_parts.rs) gets just its
// numbers in each request, as half floats; its input has one size.
//
// --track follows one object through the pictures with VNTrackObjectRequest (macOS 10.13 and
// later). The box is where the object is on the first picture, as fractions of the picture from
// its top-left corner. For each picture, standard output gets one JSON line
// {"x":..,"y":..,"w":..,"h":..,"c":..}: the box found there (the same fractions) and Vision's
// confidence from 0 to 1 (the first picture's line is the box given, at 1). kino feeds the
// pictures backwards to track back in time (backend/cutout/track.mjs).
//
// Standard input gets the pictures one after another as raw BGRA bytes, w × h × 4 bytes each (kino
// decodes them with FFmpeg). For each picture, standard output gets its matte as w × h bytes, one
// byte a pixel from 0 (background) to 255 (subject), in the same order. Errors go to standard error
// with a non-zero exit code.
//
// --instances (subject engine only): after each matte, a second w × h plane of instance labels: 0
// where no instance is, else 1 + the index of the instance strongest at that pixel. kino keeps
// only the instances an agent pointed at (cut_out points, backend/cutout/cutout.mjs).
// People who touch are one instance to Vision; they get a label each here (splitPeople).
//
// --follow keeps what an agent pointed at, in every picture: each spot adds the thing under it or
// takes it away, the whole of it (Vision's shape of it, when it has one) or only the piece there. A spot on
// a later or earlier picture corrects the selection from there, both ways. EdgeTAM (Core ML models
// kino fetched) follows it. All pictures are read before the first answer, which has the form of
// --instances: label 1 is the selection, label 2 (with --others) whoever else is in the picture.
//
// Engines:
//   subject  VNGenerateForegroundInstanceMaskRequest (macOS 14 and later): every salient object
//            that stands out from the background (a person, an animal, a product, a cup), all
//            instances together. Each picture is looked at on its own; kino smooths the edges
//            over time afterwards (backend/cutout/matte.mjs).
//   person   VNGeneratePersonSegmentationRequest (macOS 12 and later): people only. The request
//            keeps earlier mattes to steady the edges, so one request is used for the whole clip.
import Accelerate
import AVFoundation
import CoreImage
import CoreML
import CoreVideo
import Foundation
import Vision

let version = "11"

func fail(_ message: String, code: Int32 = 1) -> Never {
    FileHandle.standardError.write(Data("kino-cutout: \(message)\n".utf8))
    exit(code)
}

func osVersion() -> String {
    let v = ProcessInfo.processInfo.operatingSystemVersion
    return "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)"
}

var arguments = Array(CommandLine.arguments.dropFirst())
if arguments == ["--version"] {
    print("kino-cutout \(version)")
    exit(0)
}
if arguments == ["--engines"] {
    var subject = false
    if #available(macOS 14.0, *) { subject = true }
    var follow = false
    if #available(macOS 15.0, *) { follow = true }
    var person = false
    if #available(macOS 12.0, *) { person = true }
    print("{\"version\":\"\(version)\",\"macOS\":\"\(osVersion())\",\"subject\":\(subject),\"person\":\(person),\"track\":true,\"stabilize\":true,\"pick\":true,\"depth\":true,\"run\":true,\"follow\":\(follow)}")
    exit(0)
}

func option(_ name: String) -> String? {
    guard let index = arguments.firstIndex(of: name), index + 1 < arguments.count else { return nil }
    return arguments[index + 1]
}

// Core Image without colour management: pixels pass through as they are, so steadying never
// shifts the colours.
let plainContext = CIContext(options: [.workingColorSpace: NSNull(), .outputColorSpace: NSNull()])
let bgra: [String: Any] = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]

func videoTrack(_ asset: AVAsset, _ path: String) -> AVAssetTrack {
    guard let track = asset.tracks(withMediaType: .video).first else { fail("\(path) has no picture") }
    return track
}

func newReader(_ asset: AVAsset, _ path: String) -> AVAssetReader {
    do { return try AVAssetReader(asset: asset) } catch { fail("could not read \(path): \(error.localizedDescription)") }
}

/// --stabilize motion: one "x y r s" line a frame, how the picture moved since the frame before.
func measureMotion(_ path: String, side: Int) {
    let asset = AVURLAsset(url: URL(fileURLWithPath: path))
    let track = videoTrack(asset, path)
    let reader = newReader(asset, path)
    let output = AVAssetReaderTrackOutput(track: track, outputSettings: bgra)
    output.alwaysCopiesSampleData = false
    reader.add(output)
    guard reader.startReading() else { fail("could not read \(path): \(reader.error?.localizedDescription ?? "")") }
    var previous: CVPixelBuffer? = nil
    var previousPeople: [UInt8]? = nil
    var scale = 0.0, w = 0, h = 0
    // People (the walker in front of the camera) move on their own, so they must not drive the
    // camera path: where either frame of a pair has a person, both are painted flat mid-gray.
    var peopleRequest: AnyObject? = nil
    if #available(macOS 12.0, *), option("--people") != "keep" {
        let request = VNGeneratePersonSegmentationRequest()
        request.qualityLevel = .fast
        request.outputPixelFormat = kCVPixelFormatType_OneComponent8
        peopleRequest = request
    }
    /// One byte a pixel at w × h: 255 where a person is (grown by 4 px), else 0.
    func people(_ buffer: CVPixelBuffer) -> [UInt8]? {
        guard #available(macOS 12.0, *), let request = peopleRequest as? VNGeneratePersonSegmentationRequest,
              (try? VNImageRequestHandler(cvPixelBuffer: buffer, options: [:]).perform([request])) != nil,
              let mask = request.results?.first?.pixelBuffer else { return nil }
        CVPixelBufferLockBaseAddress(mask, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(mask, .readOnly) }
        let mw = CVPixelBufferGetWidth(mask), mh = CVPixelBufferGetHeight(mask), stride = CVPixelBufferGetBytesPerRow(mask)
        let base = CVPixelBufferGetBaseAddress(mask)!.assumingMemoryBound(to: UInt8.self)
        var out = [UInt8](repeating: 0, count: w * h)
        for y in 0..<h { for x in 0..<w where base[(y * mh / h) * stride + x * mw / w] > 32 { out[y * w + x] = 255 } }
        // Grow by 4 px (a running maximum across, then down) to cover the person's soft edge.
        let grow = 4
        var across = out
        for y in 0..<h { for x in 0..<w where out[y * w + x] == 255 { for k in max(0, x - grow)...min(w - 1, x + grow) { across[y * w + k] = 255 } } }
        out = across
        for y in 0..<h { for x in 0..<w where across[y * w + x] == 255 { for k in max(0, y - grow)...min(h - 1, y + grow) { out[k * w + x] = 255 } } }
        return out
    }
    /// A copy of `buffer` painted mid-gray where `mask` is set.
    func painted(_ buffer: CVPixelBuffer, _ mask: [UInt8]) -> CVPixelBuffer {
        var made: CVPixelBuffer?
        CVPixelBufferCreate(kCFAllocatorDefault, w, h, kCVPixelFormatType_32BGRA, [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &made)
        guard let copy = made else { fail("could not make a picture buffer") }
        CVPixelBufferLockBaseAddress(buffer, .readOnly); CVPixelBufferLockBaseAddress(copy, [])
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly); CVPixelBufferUnlockBaseAddress(copy, []) }
        let from = CVPixelBufferGetBaseAddress(buffer)!.assumingMemoryBound(to: UInt8.self), fromStride = CVPixelBufferGetBytesPerRow(buffer)
        let to = CVPixelBufferGetBaseAddress(copy)!.assumingMemoryBound(to: UInt8.self), toStride = CVPixelBufferGetBytesPerRow(copy)
        for y in 0..<h {
            memcpy(to + y * toStride, from + y * fromStride, w * 4)
            for x in 0..<w where mask[y * w + x] == 255 { let p = to + y * toStride + x * 4; p[0] = 128; p[1] = 128; p[2] = 128 }
        }
        return copy
    }
    while let sample = output.copyNextSampleBuffer() {
        autoreleasepool {
            guard let frame = CMSampleBufferGetImageBuffer(sample) else { return }
            let fw = CVPixelBufferGetWidth(frame), fh = CVPixelBufferGetHeight(frame)
            if scale == 0 {
                scale = min(1, Double(side) / Double(max(fw, fh)))
                w = max(16, Int((Double(fw) * scale).rounded())); h = max(16, Int((Double(fh) * scale).rounded()))
            }
            var made: CVPixelBuffer?
            CVPixelBufferCreate(kCFAllocatorDefault, w, h, kCVPixelFormatType_32BGRA, [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &made)
            guard let small = made else { fail("could not make a picture buffer") }
            let image = CIImage(cvPixelBuffer: frame).transformed(by: CGAffineTransform(scaleX: CGFloat(w) / CGFloat(fw), y: CGFloat(h) / CGFloat(fh)))
            plainContext.render(image, to: small)
            let found = people(small)
            defer { previous = small; previousPeople = found }
            guard var before = previous else { print("m 0 0 0 1"); return }
            var now = small
            if found != nil || previousPeople != nil {
                let a = found ?? [UInt8](repeating: 0, count: w * h), b = previousPeople ?? [UInt8](repeating: 0, count: w * h)
                let both = zip(a, b).map { max($0, $1) }
                before = painted(before, both); now = painted(small, both)
            }
            // The current frame is the reference; the warp maps the frame before onto it.
            let request = VNHomographicImageRegistrationRequest(targetedCVPixelBuffer: before, options: [:])
            let handler = VNImageRequestHandler(cvPixelBuffer: now, options: [:])
            guard (try? handler.perform([request])) != nil,
                  let found = request.results?.first as? VNImageHomographicAlignmentObservation else { print("m 0 0 0 1"); return }
            let m = found.warpTransform
            let n = Double(m[2][2] == 0 ? 1 : m[2][2])
            let a = Double(m[0][0]) / n, b = Double(m[0][1]) / n, c = Double(m[1][0]) / n, d = Double(m[1][1]) / n
            let cx = Double(w) / 2, cy = Double(h) / 2
            let wz = (Double(m[0][2]) * cx + Double(m[1][2]) * cy + Double(m[2][2])) / n
            let x = (a * cx + c * cy + Double(m[2][0]) / n) / wz - cx
            let y = (b * cx + d * cy + Double(m[2][1]) / n) / wz - cy
            let turn = atan2(b - c, a + d), size = sqrt(abs(a * d - b * c))
            print(String(format: "m %.3f %.3f %.6f %.6f", x / scale, y / scale, turn, size))
        }
    }
    if reader.status == .failed { fail("could not read \(path): \(reader.error?.localizedDescription ?? "")") }
}

/// --stabilize render: each frame moved by its line of `transformsPath`, zoomed, written as H.264.
func renderSteadied(input: String, output outPath: String, transformsPath: String, zoom: Double) {
    guard let text = try? String(contentsOfFile: transformsPath, encoding: .utf8) else { fail("could not read \(transformsPath)") }
    let moves = text.split(separator: "\n").map { $0.split(separator: " ").compactMap { Double($0) } }.filter { $0.count == 4 }
    let asset = AVURLAsset(url: URL(fileURLWithPath: input))
    let track = videoTrack(asset, input)
    let reader = newReader(asset, input)
    let videoOut = AVAssetReaderTrackOutput(track: track, outputSettings: bgra)
    videoOut.alwaysCopiesSampleData = false
    reader.add(videoOut)
    let fw = Int(track.naturalSize.width.rounded()), fh = Int(track.naturalSize.height.rounded())
    let url = URL(fileURLWithPath: outPath)
    try? FileManager.default.removeItem(at: url)
    let writer: AVAssetWriter
    do { writer = try AVAssetWriter(outputURL: url, fileType: .mp4) } catch { fail("could not write \(outPath): \(error.localizedDescription)") }
    let bitRate = max(10_000_000, Int(Double(track.estimatedDataRate) * 1.3))
    let videoIn = AVAssetWriterInput(mediaType: .video, outputSettings: [
        AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: fw, AVVideoHeightKey: fh,
        AVVideoColorPropertiesKey: [AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2,
                                    AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
                                    AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2],
        AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: bitRate, AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel],
    ])
    videoIn.expectsMediaDataInRealTime = false
    videoIn.transform = track.preferredTransform
    writer.add(videoIn)
    var attributes = bgra
    attributes[kCVPixelBufferWidthKey as String] = fw
    attributes[kCVPixelBufferHeightKey as String] = fh
    attributes[kCVPixelBufferIOSurfacePropertiesKey as String] = [String: Any]()
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: videoIn, sourcePixelBufferAttributes: attributes)
    // The sound as stored (no decoding), when the file has one the MP4 can hold.
    var soundOut: AVAssetReaderTrackOutput? = nil, soundIn: AVAssetWriterInput? = nil
    if let soundTrack = asset.tracks(withMediaType: .audio).first {
        let hint = soundTrack.formatDescriptions.first.map { $0 as! CMFormatDescription }
        let writing = AVAssetWriterInput(mediaType: .audio, outputSettings: nil, sourceFormatHint: hint)
        writing.expectsMediaDataInRealTime = false
        let reading = AVAssetReaderTrackOutput(track: soundTrack, outputSettings: nil)
        if writer.canAdd(writing), reader.canAdd(reading) { writer.add(writing); reader.add(reading); soundIn = writing; soundOut = reading }
    }
    guard reader.startReading() else { fail("could not read \(input): \(reader.error?.localizedDescription ?? "")") }
    guard writer.startWriting() else { fail("could not write \(outPath): \(writer.error?.localizedDescription ?? "")") }
    writer.startSession(atSourceTime: .zero)
    let cx = CGFloat(fw) / 2, cy = CGFloat(fh) / 2
    func placed(_ m: [Double]) -> CGAffineTransform {
        CGAffineTransform(translationX: -cx, y: -cy)
            .concatenating(CGAffineTransform(rotationAngle: CGFloat(m[2])))
            .concatenating(CGAffineTransform(scaleX: CGFloat(m[3]), y: CGFloat(m[3])))
            .concatenating(CGAffineTransform(translationX: CGFloat(m[0]), y: CGFloat(m[1])))
            .concatenating(CGAffineTransform(scaleX: CGFloat(zoom), y: CGFloat(zoom)))
            .concatenating(CGAffineTransform(translationX: cx, y: cy))
    }
    let group = DispatchGroup()
    var frames = 0
    var failure: String? = nil
    group.enter()
    var videoDone = false
    videoIn.requestMediaDataWhenReady(on: DispatchQueue(label: "kino.stabilize.video")) {
        while videoIn.isReadyForMoreMediaData && !videoDone {
            guard let sample = videoOut.copyNextSampleBuffer() else {
                videoDone = true; videoIn.markAsFinished(); group.leave(); return
            }
            autoreleasepool {
                guard let frame = CMSampleBufferGetImageBuffer(sample), let pool = adaptor.pixelBufferPool else { return }
                let move = moves.isEmpty ? [0, 0, 0, 1] : moves[min(frames, moves.count - 1)]
                frames += 1
                let image = CIImage(cvPixelBuffer: frame).clampedToExtent().transformed(by: placed(move)).cropped(to: CGRect(x: 0, y: 0, width: fw, height: fh))
                var made: CVPixelBuffer?
                CVPixelBufferPoolCreatePixelBuffer(nil, pool, &made)
                guard let out = made else { failure = "could not make a picture buffer"; return }
                plainContext.render(image, to: out)
                if !adaptor.append(out, withPresentationTime: CMSampleBufferGetPresentationTimeStamp(sample)) {
                    failure = "could not write frame \(frames): \(writer.error?.localizedDescription ?? "")"
                }
            }
            if failure != nil { videoDone = true; videoIn.markAsFinished(); group.leave(); return }
        }
    }
    if let soundIn, let soundOut {
        group.enter()
        var soundDone = false
        soundIn.requestMediaDataWhenReady(on: DispatchQueue(label: "kino.stabilize.sound")) {
            while soundIn.isReadyForMoreMediaData && !soundDone {
                guard let sample = soundOut.copyNextSampleBuffer() else { soundDone = true; soundIn.markAsFinished(); group.leave(); return }
                if !soundIn.append(sample) { soundDone = true; soundIn.markAsFinished(); group.leave(); return }
            }
        }
    }
    group.wait()
    if let failure { writer.cancelWriting(); fail(failure) }
    if reader.status == .failed { writer.cancelWriting(); fail("could not read \(input): \(reader.error?.localizedDescription ?? "")") }
    let finished = DispatchSemaphore(value: 0)
    writer.finishWriting { finished.signal() }
    finished.wait()
    guard writer.status == .completed else { fail("could not finish \(outPath): \(writer.error?.localizedDescription ?? "")") }
    print("{\"frames\":\(frames)}")
}

/// The model at `path`, compiled once into a folder beside it.
func openModel(_ path: String, on units: MLComputeUnits) -> MLModel {
    let source = URL(fileURLWithPath: path)
    let compiled = source.deletingPathExtension().appendingPathExtension("mlmodelc")
    let settings = MLModelConfiguration()
    settings.computeUnits = units
    do {
        if let ready = try? MLModel(contentsOf: compiled, configuration: settings) { return ready }
        let made = try MLModel.compileModel(at: source)
        try? FileManager.default.removeItem(at: compiled)
        do { try FileManager.default.moveItem(at: made, to: compiled) } catch {
            return try MLModel(contentsOf: made, configuration: settings)
        }
        return try MLModel(contentsOf: compiled, configuration: settings)
    } catch {
        fail("the model could not be opened: \(error.localizedDescription)")
    }
}

/// --run: one answer for each request on standard input.
@available(macOS 14.0, *)
func runModel(_ path: String) {
    let first = openModel(path, on: .cpuAndGPU)
    guard let input = first.modelDescription.inputDescriptionsByName.first, let takes = input.value.multiArrayConstraint
    else { fail("the model takes no pictures and no numbers", code: 2) }
    let shape = takes.shape.map(\.intValue)
    let outputs = first.modelDescription.outputDescriptionsByName.keys.sorted()
    func send(_ count: Int) { withUnsafeBytes(of: UInt32(count).littleEndian) { writeExactly($0.bindMemory(to: UInt8.self).baseAddress!, 4) } }
    func answer(_ model: MLModel, _ numbers: MLMultiArray) throws {
        let answer = try model.prediction(from: MLDictionaryFeatureProvider(dictionary: [input.key: MLFeatureValue(multiArray: numbers)]))
        for name in outputs {
            guard let map = answer.featureValue(for: name)?.multiArrayValue, map.dataType == .float16 else { fail("the model answered in another form") }
            send(map.count * 2)
            writeRows(map)
        }
        fflush(stdout)
    }
    guard shape.count == 4, shape[3] == 4 else {
        guard takes.dataType == .float16 else { fail("the model takes no half floats", code: 2) }
        var bytes = [UInt8](repeating: 0, count: shape.reduce(2, *))
        while readExactly(&bytes, bytes.count) {
            autoreleasepool {
                do {
                    let numbers = try MLMultiArray(shape: takes.shape, dataType: .float16)
                    numbers.withUnsafeMutableBytes { to, _ in to.copyBytes(from: bytes) }
                    try answer(first, numbers)
                } catch {
                    fail("the model could not read its numbers: \(error.localizedDescription)")
                }
            }
        }
        return
    }
    // One copy per picture size: a copy that is given another size prepares itself again (0.1 s).
    var spare: MLModel? = first, models = [Int: MLModel]()
    // Every byte as a half float.
    var plain = (0..<256).map { Float($0) }, halves = [UInt16](repeating: 0, count: 256)
    plain.withUnsafeMutableBytes { from in
        halves.withUnsafeMutableBytes { to in
            var a = vImage_Buffer(data: from.baseAddress!, height: 1, width: 256, rowBytes: 1024)
            var b = vImage_Buffer(data: to.baseAddress!, height: 1, width: 256, rowBytes: 512)
            vImageConvert_PlanarFtoPlanar16F(&a, &b, 0)
        }
    }
    var bytes = [UInt8](), head = [UInt8](repeating: 0, count: 4)
    while readExactly(&head, 4) {
        let side = head.reversed().reduce(0) { $0 << 8 | Int($1) }
        guard side > 0, side <= 4096 else { fail("a side of \(side) pixels cannot be", code: 2) }
        let count = shape[0] * side * side * 4
        if bytes.count != count { bytes = [UInt8](repeating: 0, count: count) }
        guard readExactly(&bytes, count) else { fail("the input ended before its pictures") }
        let model = models[side] ?? spare ?? openModel(path, on: .cpuAndGPU)
        (models[side], spare) = (model, nil)
        autoreleasepool {
            do {
                let pictures = try MLMultiArray(shape: [shape[0], side, side, 4].map { NSNumber(value: $0) }, dataType: .float16)
                pictures.withUnsafeMutableBytes { to, _ in
                    let to = to.bindMemory(to: UInt16.self)
                    for at in 0..<count { to[at] = halves[Int(bytes[at])] }
                }
                try answer(model, pictures)
            } catch {
                fail("the model could not read a picture: \(error.localizedDescription)")
            }
        }
    }
}

/// The numbers of `map` in order, without the gaps the graphics chip leaves between rows.
@available(macOS 12.0, *)
func writeRows(_ map: MLMultiArray) {
    let shape = map.shape.map(\.intValue), strides = map.strides.map(\.intValue)
    // How many of the last numbers lie next to each other.
    var run = 1, solid = shape.count
    while solid > 0, strides[solid - 1] == run { run *= shape[solid - 1]; solid -= 1 }
    map.withUnsafeBytes { raw in
        let base = raw.bindMemory(to: UInt8.self).baseAddress!
        for index in 0..<(map.count / run) {
            var left = index, offset = 0
            for axis in (0..<solid).reversed() { offset += left % shape[axis] * strides[axis]; left /= shape[axis] }
            writeExactly(base + offset * 2, run * 2)
        }
    }
}

if let mode = option("--stabilize") {
    guard let input = option("--input") else { fail("--stabilize needs --input <video>", code: 2) }
    if mode == "motion" {
        measureMotion(input, side: Int(option("--side") ?? "") ?? 640)
    } else if mode == "render", let output = option("--output"), let transforms = option("--transforms") {
        renderSteadied(input: input, output: output, transformsPath: transforms, zoom: Double(option("--zoom") ?? "") ?? 1)
    } else {
        fail("usage: kino-cutout --stabilize motion --input <video> | --stabilize render --input <video> --output <mp4> --transforms <file> --zoom <z>", code: 2)
    }
    exit(0)
}
if arguments.contains("--run") {
    guard #available(macOS 14.0, *) else { fail("--run needs macOS 14 or later", code: 3) }
    guard let path = option("--model") else { fail("--run needs --model <mlpackage>", code: 2) }
    runModel(path)
    exit(0)
}
let tracking = arguments.contains("--track")
let measuringDepth = arguments.contains("--depth")
let sorting = arguments.contains("--drawn")
let instances = arguments.contains("--instances")
let usage = "usage: kino-cutout --width <w> --height <h> --engine subject|person [--quality accurate|balanced]"
guard let width = Int(option("--width") ?? ""), let height = Int(option("--height") ?? ""),
      width > 0, height > 0, width <= 8192, height <= 8192 else { fail(usage, code: 2) }
let engine = option("--engine") ?? "subject"
let quality = option("--quality") ?? "accurate"
guard tracking || measuringDepth || sorting || ["subject", "person"].contains(engine), ["accurate", "balanced"].contains(quality) else { fail(usage, code: 2) }
if instances && engine != "subject" { fail("--instances needs --engine subject", code: 2) }

let pictureBytes = width * height * 4
let matteBytes = width * height

/// Reads exactly `count` bytes from standard input; false at the end of the input.
func readExactly(_ buffer: UnsafeMutablePointer<UInt8>, _ count: Int) -> Bool {
    var done = 0
    while done < count {
        let got = fread(buffer + done, 1, count - done, stdin)
        if got == 0 {
            if done == 0 { return false }
            fail("the input ended in the middle of a request (\(done) of \(count) bytes)")
        }
        done += got
    }
    return true
}

func writeExactly(_ buffer: UnsafePointer<UInt8>, _ count: Int) {
    if fwrite(buffer, 1, count, stdout) != count { fail("could not write the matte (the reader stopped)", code: 4) }
}

/// A BGRA pixel buffer holding one picture from standard input.
func pixelBuffer(from bytes: UnsafePointer<UInt8>) -> CVPixelBuffer { pixelBuffer(from: bytes, width, height, row: width * 4) }

/// A picture buffer of the `width` x `height` pixels at `bytes`, whose rows lie `row` bytes apart.
func pixelBuffer(from bytes: UnsafePointer<UInt8>, _ width: Int, _ height: Int, row length: Int) -> CVPixelBuffer {
    var made: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary
    guard CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, attributes, &made) == kCVReturnSuccess,
          let buffer = made else { fail("could not make a picture buffer") }
    CVPixelBufferLockBaseAddress(buffer, [])
    let base = CVPixelBufferGetBaseAddress(buffer)!.assumingMemoryBound(to: UInt8.self)
    let stride = CVPixelBufferGetBytesPerRow(buffer)
    for row in 0..<height { memcpy(base + row * stride, bytes + row * length, width * 4) }
    CVPixelBufferUnlockBaseAddress(buffer, [])
    return buffer
}

/// Copies a one-channel matte (8-bit or 32-bit float, any size) into `output` at width × height.
func copyMatte(_ matte: CVPixelBuffer, into output: UnsafeMutablePointer<UInt8>) {
    CVPixelBufferLockBaseAddress(matte, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(matte, .readOnly) }
    let w = CVPixelBufferGetWidth(matte), h = CVPixelBufferGetHeight(matte)
    let stride = CVPixelBufferGetBytesPerRow(matte)
    let base = CVPixelBufferGetBaseAddress(matte)!
    // First as 8-bit at the matte's own size.
    var small = [UInt8](repeating: 0, count: w * h)
    switch CVPixelBufferGetPixelFormatType(matte) {
    case kCVPixelFormatType_OneComponent8:
        for row in 0..<h { memcpy(&small[row * w], base + row * stride, w) }
    case kCVPixelFormatType_OneComponent32Float:
        for row in 0..<h {
            let line = (base + row * stride).assumingMemoryBound(to: Float.self)
            for x in 0..<w { small[row * w + x] = UInt8(max(0, min(255, (line[x] * 255).rounded()))) }
        }
    default:
        fail("Vision returned a matte in pixel format \(CVPixelBufferGetPixelFormatType(matte))")
    }
    if w == width && h == height {
        _ = small.withUnsafeBufferPointer { memcpy(output, $0.baseAddress!, matteBytes) }
        return
    }
    // A smaller matte (person segmentation) is scaled up to the picture's size.
    small.withUnsafeMutableBufferPointer { source in
        var from = vImage_Buffer(data: source.baseAddress!, height: vImagePixelCount(h), width: vImagePixelCount(w), rowBytes: w)
        var to = vImage_Buffer(data: output, height: vImagePixelCount(height), width: vImagePixelCount(width), rowBytes: width)
        let error = vImageScale_Planar8(&from, &to, nil, vImage_Flags(kvImageHighQualityResampling))
        if error != kvImageNoError { fail("could not scale the matte (vImage error \(error))") }
    }
}

let picture = UnsafeMutablePointer<UInt8>.allocate(capacity: pictureBytes)
let matte = UnsafeMutablePointer<UInt8>.allocate(capacity: matteBytes)
let labels = UnsafeMutablePointer<UInt8>.allocate(capacity: matteBytes)
let strongest = UnsafeMutablePointer<UInt8>.allocate(capacity: matteBytes)
let strongestScratch = UnsafeMutablePointer<UInt8>.allocate(capacity: matteBytes)
setvbuf(stdout, nil, _IOFBF, 1 << 20)

/// What is remembered from picture to picture about who stands where: the people of the last one,
/// how long a split has been held, and the picture itself, very small.
struct People {
    var before = [UInt8](), held = 0
    private var seen = [Int]()

    /// Forgets everyone when the picture is another shot: nobody in it stood anywhere before. (In
    /// filmed clips one picture differed from the next by at most 9; at cuts, by 12 and more.)
    mutating func look(_ now: [Int]) {
        let change = zip(now, seen).reduce(0) { $0 + abs($1.0 - $1.1) } / now.count
        if change >= 12 { (before, held) = ([], 0) }
        seen = now
    }
}

/// The picture's green, 24 a side.
func tiny(_ picture: UnsafePointer<UInt8>) -> [Int] {
    let side = 24
    return (0..<side * side).map { cell in
        let left = cell % side * width / side, top = cell / side * height / side
        var sum = 0
        for k in 0..<64 { sum += Int(picture[((top + k / 8 * height / side / 8) * width + left + k % 8 * width / side / 8) * 4 + 1]) }
        return sum / 64
    }
}

/// Vision gives people who touch one subject label. This splits each label that holds several
/// people into one label per person. The people are looked for in a crop around the label, because
/// small people are not told apart in the whole picture. A label with one person or none stays.
///
/// Now and then Vision counts a person twice or joins two for some frames. `before` holds the
/// people of the last frame: a frame that does not show the same ones takes their places from it,
/// for at most `patience` frames in a row, so someone who really comes or goes is taken up then.
@available(macOS 14.0, *)
func splitPeople(_ picture: UnsafePointer<UInt8>, _ labels: UnsafeMutablePointer<UInt8>, _ people: inout People) {
    let patience = 15
    var boxes = [UInt8: (x0: Int, y0: Int, x1: Int, y1: Int)]()
    for y in 0..<height {
        for x in 0..<width where labels[y * width + x] != 0 {
            let label = labels[y * width + x], b = boxes[label] ?? (x, y, x, y)
            boxes[label] = (min(b.x0, x), b.y0, max(b.x1, x), y)
        }
    }
    // A frame where Vision finds nothing keeps the people of the one before.
    if boxes.isEmpty { return }
    people.look(tiny(picture))
    var next = Int(boxes.keys.max()!) + 1, unsteady = false
    for (label, b) in boxes.sorted(by: { $0.key < $1.key }) {
        let pad = max(b.x1 - b.x0, b.y1 - b.y0) / 4 + 8
        let left = max(0, b.x0 - pad), top = max(0, b.y0 - pad)
        let w = min(width, b.x1 + pad + 1) - left, h = min(height, b.y1 + pad + 1) - top
        var owners = peopleIn(picture, labels, label, left, top, w, h)
        var earlier = [UInt8](repeating: 0, count: w * h)
        if !people.before.isEmpty {
            for y in 0..<h {
                for x in 0..<w where labels[(top + y) * width + left + x] == label { earlier[y * w + x] = people.before[(top + y) * width + left + x] }
            }
        }
        if !samePeople(owners, earlier) {
            unsteady = true
            if people.held < patience {
                owners = earlier
                spread(&owners, over: labels, label, left, top, w, h)
            }
        }
        // The first person keeps the label; the others get new ones.
        var names = [UInt8: UInt8]()
        for y in 0..<h {
            for x in 0..<w where owners[y * w + x] != 0 {
                let owner = owners[y * w + x]
                if names[owner] == nil {
                    if names.isEmpty { names[owner] = label } else if next <= 255 { names[owner] = UInt8(next); next += 1 } else { names[owner] = label }
                }
                labels[(top + y) * width + left + x] = names[owner]!
            }
        }
    }
    people.held = unsteady && people.held < patience ? people.held + 1 : 0
    people.before = Array(UnsafeBufferPointer(start: labels, count: matteBytes))
}

/// Whether `now` shows the people of `earlier`, one for one. True when there were not several
/// people here, or something else is here now (a cut), so `now` is taken as it is.
func samePeople(_ now: [UInt8], _ earlier: [UInt8]) -> Bool {
    var shared = [UInt8: [UInt8: Int]](), old = [UInt8: Int](), new = [UInt8: Int]()
    for i in stride(from: 0, to: now.count, by: 3) {
        if earlier[i] != 0 { old[earlier[i], default: 0] += 1 }
        if now[i] != 0 { new[now[i], default: 0] += 1 }
        if earlier[i] != 0 && now[i] != 0 { shared[earlier[i], default: [:]][now[i], default: 0] += 1 }
    }
    let people = old.filter { $0.value * 8 > old.values.max()! }.keys
    if people.count < 2 { return true }
    if !new.isEmpty && old.values.reduce(0, +) * 3 < new.values.reduce(0, +) { return true }
    var taken = Set<UInt8>()
    for person in people {
        guard let match = shared[person]?.max(by: { $0.value < $1.value }),
              match.value * 2 > old[person]!, match.value * 2 > new[match.key]!, taken.insert(match.key).inserted else { return false }
    }
    return taken.count == new.count
}

/// Gives each pixel of `label` that has no owner yet the nearest one.
func spread(_ owners: inout [UInt8], over labels: UnsafePointer<UInt8>, _ label: UInt8, _ left: Int, _ top: Int, _ w: Int, _ h: Int) {
    var queue = owners.indices.filter { owners[$0] != 0 }, at = 0
    while at < queue.count {
        let i = queue[at], x = i % w, y = i / w
        at += 1
        for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] where nx >= 0 && ny >= 0 && nx < w && ny < h {
            let n = ny * w + nx
            if owners[n] == 0 && labels[(top + ny) * width + left + nx] == label { owners[n] = owners[i]; queue.append(n) }
        }
    }
}

/// Which person (1, 2, ...) each pixel of `label` in the crop belongs to; 0 outside the label.
/// All 0 when the crop does not show at least two people.
@available(macOS 14.0, *)
func peopleIn(_ picture: UnsafePointer<UInt8>, _ labels: UnsafePointer<UInt8>, _ label: UInt8,
              _ left: Int, _ top: Int, _ w: Int, _ h: Int) -> [UInt8] {
    let none = [UInt8](repeating: 0, count: w * h)
    let request = VNGeneratePersonInstanceMaskRequest()
    let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer(from: picture + (top * width + left) * 4, w, h, row: width * 4), options: [:])
    guard (try? handler.perform([request])) != nil, let found = request.results?.first, found.allInstances.count > 1 else { return none }
    var owners = none, strongest = [Float](repeating: 0.1, count: w * h)
    var areas = [Int](repeating: 0, count: found.allInstances.count + 1)
    for (order, person) in found.allInstances.sorted().enumerated() {
        guard let mask = try? found.generateScaledMaskForImage(forInstances: IndexSet(integer: person), from: handler),
              CVPixelBufferGetPixelFormatType(mask) == kCVPixelFormatType_OneComponent32Float,
              CVPixelBufferGetWidth(mask) == w, CVPixelBufferGetHeight(mask) == h else { return none }
        CVPixelBufferLockBaseAddress(mask, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(mask, .readOnly) }
        let row = CVPixelBufferGetBytesPerRow(mask)
        for y in 0..<h {
            let line = (CVPixelBufferGetBaseAddress(mask)! + y * row).assumingMemoryBound(to: Float.self)
            for x in 0..<w where line[x] > strongest[y * w + x] && labels[(top + y) * width + left + x] == label {
                strongest[y * w + x] = line[x]; owners[y * w + x] = UInt8(order + 1)
            }
        }
    }
    for owner in owners { areas[Int(owner)] += 1 }
    areas[0] = 0
    // A scrap much smaller than the largest person is not a person.
    let real = areas.indices.filter { areas[$0] * 8 > areas.max()! }
    guard real.count > 1 else { return none }
    var renamed = [UInt8](repeating: 0, count: areas.count)
    for (order, person) in real.enumerated() { renamed[person] = UInt8(order + 1) }
    // What no one claimed (a bag, a shoe) goes to the nearest person.
    for i in owners.indices { owners[i] = renamed[Int(owners[i])] }
    spread(&owners, over: labels, label, left, top, w, h)
    return owners
}

if measuringDepth {
    guard let path = option("--model") else { fail("--depth needs --model <mlpackage>", code: 2) }
    let model = openModel(path, on: .cpuAndNeuralEngine)
    guard let input = model.modelDescription.inputDescriptionsByName.keys.first,
          let output = model.modelDescription.outputDescriptionsByName.keys.first else { fail("the depth model has no picture input") }
    while readExactly(picture, pictureBytes) {
        autoreleasepool {
            do {
                let asked = try MLDictionaryFeatureProvider(dictionary: [input: MLFeatureValue(pixelBuffer: pixelBuffer(from: picture))])
                guard let map = try model.prediction(from: asked).featureValue(for: output)?.imageBufferValue,
                      CVPixelBufferGetPixelFormatType(map) == kCVPixelFormatType_OneComponent16Half,
                      CVPixelBufferGetWidth(map) == width, CVPixelBufferGetHeight(map) == height else { fail("the depth model answered in another form") }
                CVPixelBufferLockBaseAddress(map, .readOnly)
                defer { CVPixelBufferUnlockBaseAddress(map, .readOnly) }
                let base = CVPixelBufferGetBaseAddress(map)!.assumingMemoryBound(to: UInt8.self)
                let stride = CVPixelBufferGetBytesPerRow(map)
                for row in 0..<height { writeExactly(base + row * stride, width * 2) }
                // kino waits for this answer before it sends more pictures.
                fflush(stdout)
            } catch {
                fail("the depth model could not read a picture: \(error.localizedDescription)")
            }
        }
    }
    exit(0)
}

if sorting {
    let request = VNClassifyImageRequest()
    while readExactly(picture, pictureBytes) {
        autoreleasepool {
            do {
                try VNImageRequestHandler(cvPixelBuffer: pixelBuffer(from: picture), options: [:]).perform([request])
                print(request.results?.first { $0.identifier == "illustrations" }?.confidence ?? 0)
            } catch {
                fail("Vision could not sort a picture: \(error.localizedDescription)")
            }
        }
    }
    exit(0)
}

if tracking {
    let parts = (option("--box") ?? "").split(separator: ",").compactMap { Double($0) }
    guard parts.count == 4, parts[2] > 0, parts[3] > 0 else { fail("--track needs --box x,y,w,h (fractions of the picture)", code: 2) }
    // Vision's boxes are fractions with a bottom-left origin.
    var last = VNDetectedObjectObservation(boundingBox: CGRect(x: parts[0], y: 1 - parts[1] - parts[3], width: parts[2], height: parts[3]))
    let level: VNRequestTrackingLevel = option("--level") == "fast" ? .fast : .accurate
    let sequence = VNSequenceRequestHandler()
    var first = true
    var lost = false
    func line(_ box: CGRect, _ confidence: Float) {
        let text = String(format: "{\"x\":%.5f,\"y\":%.5f,\"w\":%.5f,\"h\":%.5f,\"c\":%.3f}\n", box.minX, 1 - box.maxY, box.width, box.height, confidence)
        FileHandle.standardOutput.write(Data(text.utf8))
    }
    while readExactly(picture, pictureBytes) {
        autoreleasepool {
            if first { first = false; line(last.boundingBox, 1); return }
            // Once Vision loses the object it is not looked for again: the last box is kept at 0.
            if lost { line(last.boundingBox, 0); return }
            let buffer = pixelBuffer(from: picture)
            let request = VNTrackObjectRequest(detectedObjectObservation: last)
            request.trackingLevel = level
            do {
                try sequence.perform([request], on: buffer)
                if let found = request.results?.first as? VNDetectedObjectObservation {
                    last = found
                    line(found.boundingBox, found.confidence)
                } else { lost = true; line(last.boundingBox, 0) }
            } catch {
                lost = true
                line(last.boundingBox, 0)
            }
        }
    }
    exit(0)
}

/// Vision's subjects of one picture, as `matte`, and with `instances` which one each pixel of it
/// belongs to, as `labels`. `people` is kept from picture to picture.
@available(macOS 14.0, *)
func findSubjects(_ picture: UnsafePointer<UInt8>, instances: Bool, _ people: inout People) {
    let request = VNGenerateForegroundInstanceMaskRequest()
    let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer(from: picture), options: [:])
    if instances { memset(labels, 0, matteBytes) }
    do {
        try handler.perform([request])
        guard let found = request.results?.first, !found.allInstances.isEmpty else { memset(matte, 0, matteBytes); return }
        let scaled = try found.generateScaledMaskForImage(forInstances: found.allInstances, from: handler)
        copyMatte(scaled, into: matte)
        if !instances { return }
        // Each pixel takes the instance whose own soft mask is strongest there.
        memset(strongest, 0, matteBytes)
        for (order, instance) in found.allInstances.sorted().prefix(255).enumerated() {
            let one = try found.generateScaledMaskForImage(forInstances: IndexSet(integer: instance), from: handler)
            copyMatte(one, into: strongestScratch)
            for i in 0..<matteBytes where strongestScratch[i] > strongest[i] {
                strongest[i] = strongestScratch[i]; labels[i] = UInt8(order + 1)
            }
        }
        splitPeople(picture, labels, &people)
    } catch {
        fail("Vision could not find the subject: \(error.localizedDescription)")
    }
}

// --- Following what was pointed at (--follow) ---------------------------------------------------

/// One spot an agent pointed at: a frame, a place in pixels, whether it adds or takes away, and
/// whether it means only the piece under it or the whole thing.
struct Spot { let frame: Int, x: Int, y: Int, add: Bool, part: Bool }

/// What the model remembers of one frame.
struct Remembered { let features: [Float16], places: [Float16], pointer: [Float16] }

/// A mask as the model gives it: values over 0 are the selection (`low` 256 and `high` 1024 a side).
struct Logits { var low: [Float16], high: [Float16], pointer: [Float16], seen: Bool }

/// Follows one selection through the frames with EdgeTAM (four Core ML models). It looks at a part
/// of the picture (`region`), so a small thing is seen large. `known` are the frames someone
/// pointed at: every other frame is worked out from them and from the frames just before it.
@available(macOS 15.0, *)
final class Follower {
    static let low = 256, high = 1024, recent = 6, slots = 7, latents = 512, depth = 64, pointers = 16
    private let encoder: MLModel, initializer: MLModel, remember: MLModel, propagator: MLModel
    private let frames: UnsafePointer<UInt8>, width: Int, height: Int
    private let square: CVPixelBuffer
    private var times = [Float16]()
    var region = CGRect.zero
    var known = [Int: Remembered]()

    init(_ folder: String, _ frames: UnsafePointer<UInt8>, _ width: Int, _ height: Int) {
        let settings = MLModelConfiguration()
        settings.computeUnits = .cpuAndGPU
        func open(_ name: String) -> MLModel {
            let source = URL(fileURLWithPath: folder).appendingPathComponent("EdgeTAMVideo\(name).mlpackage")
            let compiled = source.deletingPathExtension().appendingPathExtension("mlmodelc")
            do {
                if let ready = try? MLModel(contentsOf: compiled, configuration: settings) { return ready }
                let made = try MLModel.compileModel(at: source)
                try? FileManager.default.removeItem(at: compiled)
                do { try FileManager.default.moveItem(at: made, to: compiled) } catch { return try MLModel(contentsOf: made, configuration: settings) }
                return try MLModel(contentsOf: compiled, configuration: settings)
            } catch { fail("the model that follows a selection could not be opened: \(error.localizedDescription)") }
        }
        (encoder, initializer, remember, propagator) = (open("ImageEncoder"), open("Initializer"), open("MemoryEncoder"), open("Propagator"))
        (self.frames, self.width, self.height) = (frames, width, height)
        var made: CVPixelBuffer?
        CVPixelBufferCreate(nil, Follower.high, Follower.high, kCVPixelFormatType_32BGRA, [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &made)
        guard let square = made else { fail("could not make a picture buffer") }
        self.square = square
    }

    private func answer(_ model: MLModel, _ inputs: [String: MLFeatureValue]) -> MLFeatureProvider {
        do { return try model.prediction(from: MLDictionaryFeatureProvider(dictionary: inputs)) } catch {
            fail("the model could not follow the selection: \(error.localizedDescription)")
        }
    }

    /// The numbers of an answer in order, without the gaps the graphics chip leaves between rows.
    private func numbers(_ answer: MLFeatureProvider, _ name: String) -> [Float16] {
        guard let map = answer.featureValue(for: name)?.multiArrayValue, map.dataType == .float16 else { fail("the model gave no \(name)") }
        let shape = map.shape.map(\.intValue), strides = map.strides.map(\.intValue), row = shape.last!
        let from = map.dataPointer.assumingMemoryBound(to: Float16.self)
        return [Float16](unsafeUninitializedCapacity: map.count) { to, count in
            for r in 0..<(map.count / row) {
                var left = r, offset = 0
                for axis in (0..<shape.count - 1).reversed() { offset += left % shape[axis] * strides[axis]; left /= shape[axis] }
                for i in 0..<row { to[r * row + i] = from[offset + i * strides.last!] }
            }
            count = map.count
        }
    }

    private func input(_ shape: [Int], _ fill: (UnsafeMutablePointer<Float16>) -> Void) -> MLFeatureValue {
        guard let map = try? MLMultiArray(shape: shape.map { NSNumber(value: $0) }, dataType: .float16) else { fail("no memory for the model") }
        let to = map.dataPointer.assumingMemoryBound(to: Float16.self)
        to.initialize(repeating: 0, count: map.count)
        fill(to)
        return MLFeatureValue(multiArray: map)
    }

    /// What the model sees in the region of a frame.
    private func look(_ frame: Int) -> [String: MLFeatureValue] {
        CVPixelBufferLockBaseAddress(square, [])
        let start = frames + ((frame * height + Int(region.minY)) * width + Int(region.minX)) * 4
        var from = vImage_Buffer(data: UnsafeMutableRawPointer(mutating: start), height: vImagePixelCount(region.height), width: vImagePixelCount(region.width), rowBytes: width * 4)
        var to = vImage_Buffer(data: CVPixelBufferGetBaseAddress(square)!, height: 1024, width: 1024, rowBytes: CVPixelBufferGetBytesPerRow(square))
        vImageScale_ARGB8888(&from, &to, nil, vImage_Flags(kvImageHighQualityResampling))
        CVPixelBufferUnlockBaseAddress(square, [])
        let seen = answer(encoder, ["image": MLFeatureValue(pixelBuffer: square)])
        return Dictionary(uniqueKeysWithValues: seen.featureNames.map { ($0, seen.featureValue(for: $0)!) })
    }

    /// Remembers a frame someone pointed at: `start` (what was followed up to there) with each
    /// spot's piece added or taken away. `whole` gives the thing under a spot, when one is known.
    func point(_ frame: Int, _ spots: [Spot], from start: Logits?, whole: (Spot) -> ((Int, Int) -> Bool)?) -> Logits {
        let seen = look(frame), high = Follower.high, low = Follower.low
        var all = start ?? Logits(low: [Float16](repeating: -10, count: low * low), high: [Float16](repeating: -10, count: high * high), pointer: [], seen: true)
        var largest = -1
        for spot in spots {
            let place = input([1, 1, 2]) { to in
                to[0] = Float16((CGFloat(spot.x) + 0.5 - region.minX) / region.width * 1024)
                to[1] = Float16((CGFloat(spot.y) + 0.5 - region.minY) / region.height * 1024)
            }
            let label = try! MLMultiArray(shape: [1, 1], dataType: .int32)
            label[0] = 1
            let found = answer(initializer, ["initial_vision_features": seen["initial_vision_features"]!, "high_res_feature_0": seen["high_res_feature_0"]!,
                                             "high_res_feature_1": seen["high_res_feature_1"]!, "point_coords": place, "point_labels": MLFeatureValue(multiArray: label)])
            var piece = Logits(low: numbers(found, "low_res_mask"), high: numbers(found, "high_res_mask"), pointer: numbers(found, "object_pointer"), seen: true)
            if !spot.part, let inside = whole(spot) {
                func drawn(_ side: Int) -> [Float16] {
                    (0..<side * side).map { i in
                        let x = Int(region.minX + (CGFloat(i % side) + 0.5) / CGFloat(side) * region.width), y = Int(region.minY + (CGFloat(i / side) + 0.5) / CGFloat(side) * region.height)
                        return inside(min(x, width - 1), min(y, height - 1)) ? 10 : -10
                    }
                }
                let thing = drawn(low), chosen = all.low.reduce(0) { $0 + ($1 > 0 ? 1 : 0) }
                // A thing that is most of the selection holds what is wanted too (two people Vision
                // sees as one): only the piece under the spot is taken away then.
                let shared = zip(thing, all.low).reduce(0) { $0 + ($1.0 > 0 && $1.1 > 0 ? 1 : 0) }
                if spot.add || shared * 2 < chosen { (piece.low, piece.high) = (thing, drawn(high)) }
            }
            for i in all.low.indices { all.low[i] = spot.add ? max(all.low[i], piece.low[i]) : min(all.low[i], -piece.low[i]) }
            for i in all.high.indices { all.high[i] = spot.add ? max(all.high[i], piece.high[i]) : min(all.high[i], -piece.high[i]) }
            let area = piece.low.reduce(0) { $0 + ($1 > 0 ? 1 : 0) }
            if start == nil, spot.add, area > largest { (largest, all.pointer) = (area, piece.pointer) }
        }
        let made = answer(remember, ["raw_vision_features": seen["raw_vision_features"]!, "object_score": input([1, 1]) { $0[0] = 10 },
                                     "high_res_mask": input([1, 1, high, high]) { to in for (i, v) in all.high.enumerated() { to[i] = v } }])
        times = numbers(made, "temporal_positions")
        known[frame] = Remembered(features: numbers(made, "memory_features"), places: numbers(made, "memory_positions"), pointer: all.pointer)
        return all
    }

    /// Follows from a known frame to `end` (`step` frames at a time, `end` always among them) and
    /// hands on each frame's mask.
    func follow(from start: Int, to end: Int, step: Int, _ found: (Int, Logits) -> Void) {
        var recent = [Remembered](), frame = start
        while frame != end {
            frame += frame < end ? min(step, end - frame) : max(-step, end - frame)
            autoreleasepool {
                let mask = next(frame, start, &recent)
                found(frame, mask)
            }
        }
    }

    private func next(_ frame: Int, _ start: Int, _ recent: inout [Remembered]) -> Logits {
        let seen = look(frame), row = Follower.latents * Follower.depth
        // The nearest known frames, the one this started from first; then the frames just passed.
        let sure = known.keys.sorted { abs($0 - start) < abs($1 - start) }.prefix(4).map { known[$0]! }
        let near = Array(recent.reversed())
        let bank: [(Remembered, Int)] = sure.map { ($0, Follower.recent) } + near.prefix(Follower.slots - sure.count).enumerated().map { ($1, $0) }
        let names = Array((sure + near).prefix(Follower.pointers))
        let answered = answer(propagator, [
            "raw_vision_features": seen["raw_vision_features"]!, "high_res_feature_0": seen["high_res_feature_0"]!, "high_res_feature_1": seen["high_res_feature_1"]!,
            "spatial_bank": input([1, Follower.slots, Follower.latents, Follower.depth]) { to in
                for (slot, (memory, _)) in bank.enumerated() { for i in 0..<row { to[slot * row + i] = memory.features[i] } }
            },
            "spatial_positions": input([1, Follower.slots, Follower.latents, Follower.depth]) { to in
                for (slot, (memory, age)) in bank.enumerated() {
                    for i in 0..<row { to[slot * row + i] = memory.places[i] + times[age * Follower.depth + i % Follower.depth] }
                }
            },
            "pointer_bank": input([1, Follower.pointers, 256]) { to in
                for (at, memory) in names.enumerated() { for i in 0..<256 { to[at * 256 + i] = memory.pointer[i] } }
            },
            // 0 where there is something to remember, else far below it; four numbers a pointer.
            "attention_bias": input([1, 1, 1, Follower.slots * Follower.latents + Follower.pointers * 4]) { to in
                for i in bank.count * Follower.latents..<Follower.slots * Follower.latents { to[i] = -1e4 }
                for i in names.count * 4..<Follower.pointers * 4 { to[Follower.slots * Follower.latents + i] = -1e4 }
            },
            "rotary_weight": input([1, Follower.slots * 256]) { to in for i in 0..<bank.count * 256 { to[i] = 1 } },
        ])
        let pointer = numbers(answered, "object_pointer")
        recent.append(Remembered(features: numbers(answered, "memory_features"), places: numbers(answered, "memory_positions"), pointer: pointer))
        if recent.count > Follower.pointers { recent.removeFirst() }
        return Logits(low: numbers(answered, "low_res_mask"), high: numbers(answered, "high_res_mask"), pointer: pointer, seen: numbers(answered, "object_score")[0] > 0)
    }
}

/// Every `step`-th frame's mask in the follower's region, from all the spots. A spot at a later or
/// earlier frame corrects what was followed up to there; then every frame is worked out from the
/// pointed frame nearest to it.
@available(macOS 15.0, *)
func followSpots(_ follower: Follower, _ spots: [Spot], _ count: Int, step: Int, whole: (Spot) -> ((Int, Int) -> Bool)?) -> [Int: Logits] {
    follower.known = [:]
    let first = spots[0].frame
    var masks = [Int: Logits]()
    func at(_ frame: Int) -> [Spot] { spots.filter { $0.frame == frame } }
    masks[first] = follower.point(first, at(first), from: nil, whole: whole)
    for frame in Set(spots.map(\.frame)).subtracting([first]).sorted(by: { abs($0 - first) < abs($1 - first) }) {
        let near = follower.known.keys.min { abs($0 - frame) < abs($1 - frame) }!
        var last: Logits?
        follower.follow(from: near, to: frame, step: step) { _, mask in last = mask }
        masks[frame] = follower.point(frame, at(frame), from: last, whole: whole)
    }
    let known = follower.known.keys.sorted()
    for (n, frame) in known.enumerated() {
        let before = n == 0 ? 0 : (known[n - 1] + frame) / 2 + 1, after = n + 1 == known.count ? count - 1 : (frame + known[n + 1]) / 2
        for end in [before, after] where end != frame {
            follower.follow(from: frame, to: end, step: step) { at, mask in
                var kept = mask
                // Only the small mask is used from here on.
                kept.high = []
                masks[at] = kept
            }
        }
    }
    return masks
}

/// Who else is in a frame: Vision's subjects without the selection. In the shape that is mostly
/// the selection, a thin rim left over is its own edge; more than that is someone else's.
func othersIn(_ labels: [UInt8], _ found: [UInt8], _ selection: [UInt8], _ width: Int, _ height: Int) -> [UInt8] {
    var all = [Int](repeating: 0, count: 256), shared = all
    for i in labels.indices where labels[i] != 0 {
        all[Int(labels[i])] += 1
        if selection[i] >= 128 { shared[Int(labels[i])] += 1 }
    }
    var near = selection.map { $0 >= 128 ? UInt8(255) : 0 }, scratch = near
    let rim = vImagePixelCount(max(width, height) / 160 | 1)
    near.withUnsafeMutableBufferPointer { from in
        scratch.withUnsafeMutableBufferPointer { to in
            var a = vImage_Buffer(data: from.baseAddress!, height: vImagePixelCount(height), width: vImagePixelCount(width), rowBytes: width)
            var b = vImage_Buffer(data: to.baseAddress!, height: vImagePixelCount(height), width: vImagePixelCount(width), rowBytes: width)
            vImageMax_Planar8(&a, &b, nil, 0, 0, rim, rim, vImage_Flags(kvImageEdgeExtend))
        }
    }
    return labels.indices.map { i in
        let label = Int(labels[i])
        if label == 0 || selection[i] >= 128 { return 0 }
        return shared[label] * 2 > all[label] && scratch[i] > 0 ? 0 : found[i]
    }
}

/// --follow: reads every picture, follows the spots through them and answers as --instances does:
/// label 1 is the selection, label 2 whoever else is there (with --others).
@available(macOS 15.0, *)
func followAll(_ models: String, _ spots: [Spot], others: Bool) {
    // The pictures wait in a file, as a spot may be anywhere in them. Its name is gone at once.
    let path = NSTemporaryDirectory() + "kino-follow-\(UUID().uuidString)"
    let file = open(path, O_RDWR | O_CREAT | O_EXCL, 0o600)
    unlink(path)
    guard file >= 0 else { fail("the pictures could not be kept") }
    var count = 0
    while readExactly(picture, pictureBytes) {
        // About 34 s of 1080p at 30 frames a second.
        if (count + 1) * pictureBytes > 8 << 30 {
            fail("this part is too long to follow a selection through (\(count) pictures is the most at this size): cut out a shorter span with at and dur")
        }
        var done = 0
        while done < pictureBytes {
            let n = write(file, picture + done, pictureBytes - done)
            if n <= 0 { fail("the pictures could not be kept (is the disk full?)") }
            done += n
        }
        count += 1
    }
    guard count > 0, let map = mmap(nil, count * pictureBytes, PROT_READ, MAP_PRIVATE, file, 0), map != MAP_FAILED else { return }
    let frames = UnsafePointer(map.assumingMemoryBound(to: UInt8.self))
    let spots = spots.map { Spot(frame: min($0.frame, count - 1), x: $0.x, y: $0.y, add: $0.add, part: $0.part) }

    // Core ML writes notes of its own to standard output, where the answer goes: not there.
    let answers = dup(1)
    dup2(2, 1)
    // What Vision sees as one thing under each spot that means the whole of it.
    var things = [Int: [UInt8]]()
    for frame in Set(spots.filter { !$0.part }.map(\.frame)) {
        var people = People()
        findSubjects(frames + frame * pictureBytes, instances: true, &people)
        things[frame] = (0..<matteBytes).map { matte[$0] >= 128 ? labels[$0] : 0 }
    }
    func whole(_ spot: Spot) -> ((Int, Int) -> Bool)? {
        guard let plane = things[spot.frame], plane[spot.y * width + spot.x] != 0 else { return nil }
        let thing = plane[spot.y * width + spot.x]
        return { x, y in plane[y * width + x] == thing }
    }

    let follower = Follower(models, frames, width, height), low = Follower.low
    // First the whole picture, some of the frames: where the selection goes. Then that part, all.
    follower.region = CGRect(x: 0, y: 0, width: width, height: height)
    var box: (x0: Int, y0: Int, x1: Int, y1: Int)?
    for mask in followSpots(follower, spots, count, step: 4, whole: whole).values where mask.seen {
        for i in mask.low.indices where mask.low[i] > 0 {
            let x = i % low, y = i / low, b = box ?? (x, y, x, y)
            box = (min(b.x0, x), min(b.y0, y), max(b.x1, x), max(b.y1, y))
        }
    }
    if let b = box {
        let left = b.x0 * width / low, right = (b.x1 + 1) * width / low, top = b.y0 * height / low, bottom = (b.y1 + 1) * height / low
        let side = max(right - left, bottom - top, 128) * 14 / 10
        let w = min(width, side), h = min(height, side)
        let x = max(0, min(width - w, (left + right - w) / 2)), y = max(0, min(height - h, (top + bottom - h) / 2))
        follower.region = CGRect(x: x, y: y, width: w, height: h)
    }
    let masks = followSpots(follower, spots, count, step: 1, whole: whole)
    fflush(stdout)
    dup2(answers, 1)
    close(answers)
    let (left, top, w, h) = (Int(follower.region.minX), Int(follower.region.minY), Int(follower.region.width), Int(follower.region.height))

    var people = People(), found = [UInt8](repeating: 0, count: matteBytes), whose = found
    for frame in 0..<count {
        autoreleasepool {
            var selection = [UInt8](repeating: 0, count: matteBytes)
            if let mask = masks[frame], mask.seen {
                var small = mask.low.map { Float($0) }, large = [Float](repeating: 0, count: w * h)
                small.withUnsafeMutableBytes { from in
                    large.withUnsafeMutableBytes { to in
                        var a = vImage_Buffer(data: from.baseAddress!, height: vImagePixelCount(low), width: vImagePixelCount(low), rowBytes: low * 4)
                        var b = vImage_Buffer(data: to.baseAddress!, height: vImagePixelCount(h), width: vImagePixelCount(w), rowBytes: w * 4)
                        vImageScale_PlanarF(&a, &b, nil, vImage_Flags(kvImageHighQualityResampling))
                    }
                }
                for y in 0..<h {
                    for x in 0..<w {
                        // Steep, so a part the model doubts leaves no haze.
                        let v = 255 / (1 + exp(-3 * large[y * w + x]))
                        if v > 12 { selection[(top + y) * width + left + x] = UInt8(v) }
                    }
                }
            }
            if others {
                findSubjects(frames + frame * pictureBytes, instances: true, &people)
                // Where Vision finds no one, they are where they were.
                if UnsafeBufferPointer(start: labels, count: matteBytes).contains(where: { $0 != 0 }) {
                    found = Array(UnsafeBufferPointer(start: matte, count: matteBytes))
                    whose = Array(UnsafeBufferPointer(start: labels, count: matteBytes))
                }
                let rest = othersIn(whose, found, selection, width, height)
                for i in 0..<matteBytes {
                    labels[i] = rest[i] > 0 ? 2 : selection[i] > 0 ? 1 : 0
                    matte[i] = rest[i] > 0 ? rest[i] : selection[i]
                }
            } else {
                for i in 0..<matteBytes { matte[i] = selection[i]; labels[i] = selection[i] > 0 ? 1 : 0 }
            }
            writeExactly(matte, matteBytes)
            writeExactly(labels, matteBytes)
        }
    }
    munmap(map, count * pictureBytes)
}

if arguments.contains("--follow") {
    guard #available(macOS 15.0, *) else { fail("following a selection needs macOS 15 or later", code: 3) }
    // frame,x,y,add|drop,whole|part;...
    let spots = (option("--spots") ?? "").split(separator: ";").compactMap { text -> Spot? in
        let parts = text.split(separator: ",")
        guard parts.count == 5, let frame = Int(parts[0]), let x = Int(parts[1]), let y = Int(parts[2]), frame >= 0,
              (0..<width).contains(x), (0..<height).contains(y) else { return nil }
        return Spot(frame: frame, x: x, y: y, add: parts[3] == "add", part: parts[4] == "part")
    }
    guard let models = option("--models"), !spots.isEmpty else { fail("--follow needs --models <folder> --spots <frame,x,y,add|drop,whole|part;...>", code: 2) }
    followAll(models, spots, others: arguments.contains("--others"))
    fflush(stdout)
    exit(0)
}

if engine == "subject" {
    guard #available(macOS 14.0, *) else { fail("the subject engine needs macOS 14 or later; use --engine person", code: 3) }
    var people = People()
    while readExactly(picture, pictureBytes) {
        autoreleasepool {
            findSubjects(picture, instances: instances, &people)
            writeExactly(matte, matteBytes)
            if instances { writeExactly(labels, matteBytes) }
        }
    }
} else {
    guard #available(macOS 12.0, *) else { fail("the person engine needs macOS 12 or later", code: 3) }
    let request = VNGeneratePersonSegmentationRequest()
    request.qualityLevel = quality == "balanced" ? .balanced : .accurate
    request.outputPixelFormat = kCVPixelFormatType_OneComponent8
    let sequence = VNSequenceRequestHandler()
    while readExactly(picture, pictureBytes) {
        autoreleasepool {
            let buffer = pixelBuffer(from: picture)
            do {
                try sequence.perform([request], on: buffer)
                if let found = request.results?.first { copyMatte(found.pixelBuffer, into: matte) }
                else { memset(matte, 0, matteBytes) }
            } catch {
                fail("Vision could not find the person: \(error.localizedDescription)")
            }
            writeExactly(matte, matteBytes)
        }
    }
}
fflush(stdout)

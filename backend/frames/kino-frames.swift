// kino-frames: footage motion blur and in-between frames with Apple's VideoToolbox frame
// processor (VTFrameProcessor, macOS 15.4 and later on Apple silicon). Part of kino (MIT).
//
//   kino-frames --version
//   kino-frames --abilities              {"blur":true,"inbetween":true,"macOS":"15.4.0"}
//   kino-frames --width W --height H --count N [--factor F] [--strengths s0,s1,...]
//
// It reads N pictures of W × H BGRA (4 bytes a pixel, no row padding) on stdin, and writes on
// stdout, for each picture i: the picture with motion blur of strength s_i (1 to 100, from the
// motion between i - 1, i and i + 1; 0 keeps it as it is), then, when F > 1 and i is not the last,
// F - 1 new pictures between i and i + 1 at phases 1/F, 2/F, ... (made from the blurred pictures,
// so a slow stretch keeps the blur it has). (N - 1) × F + 1 pictures in all, the same size.
// backend/media-frames.mjs runs it between two FFmpeg processes and keeps the result.
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

let VERSION = "kino-frames 1"

func fail(_ message: String) -> Never {
  FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
  exit(1)
}

func osVersion() -> String {
  let v = ProcessInfo.processInfo.operatingSystemVersion
  return "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)"
}

let args = CommandLine.arguments
func option(_ name: String) -> String? {
  guard let index = args.firstIndex(of: name), index + 1 < args.count else { return nil }
  return args[index + 1]
}

if args.contains("--version") { print(VERSION); exit(0) }

if args.contains("--abilities") {
  var blur = false
  var inbetween = false
  if #available(macOS 15.4, *) {
    blur = VTMotionBlurConfiguration.isSupported
    inbetween = VTFrameRateConversionConfiguration.isSupported
  }
  print("{\"blur\":\(blur),\"inbetween\":\(inbetween),\"macOS\":\"\(osVersion())\"}")
  exit(0)
}

guard let width = option("--width").flatMap(Int.init), let height = option("--height").flatMap(Int.init),
      let count = option("--count").flatMap(Int.init), width > 0, height > 0, count > 0 else {
  fail("usage: kino-frames --width W --height H --count N [--factor F] [--strengths s0,s1,...]")
}
let factor = max(1, option("--factor").flatMap(Int.init) ?? 1)
let strengthList = (option("--strengths") ?? "").split(separator: ",").map { Int($0) ?? 0 }
func strength(_ index: Int) -> Int {
  if strengthList.isEmpty { return 0 }
  return max(0, min(100, index < strengthList.count ? strengthList[index] : strengthList.last!))
}
let frameBytes = width * height * 4

func readExactly(_ handle: FileHandle, _ length: Int) -> Data? {
  var data = Data(capacity: length)
  while data.count < length {
    let chunk = handle.readData(ofLength: length - data.count)
    if chunk.isEmpty { return nil }
    data.append(chunk)
  }
  return data
}

func writeAll(_ data: Data) {
  FileHandle.standardOutput.write(data)
}

// An IOSurface-backed BGRA picture with the processor's attributes.
func makeBuffer(_ attributes: [String: Any]) -> CVPixelBuffer {
  var merged = attributes
  merged[kCVPixelBufferPixelFormatTypeKey as String] = kCVPixelFormatType_32BGRA
  merged[kCVPixelBufferWidthKey as String] = width
  merged[kCVPixelBufferHeightKey as String] = height
  merged[kCVPixelBufferIOSurfacePropertiesKey as String] = [String: Any]()
  var buffer: CVPixelBuffer?
  let status = CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_32BGRA, merged as CFDictionary, &buffer)
  guard status == kCVReturnSuccess, let made = buffer else { fail("could not make a \(width)x\(height) picture (\(status))") }
  return made
}

func fill(_ buffer: CVPixelBuffer, _ data: Data) {
  CVPixelBufferLockBaseAddress(buffer, [])
  defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
  let base = CVPixelBufferGetBaseAddress(buffer)!
  let stride = CVPixelBufferGetBytesPerRow(buffer)
  data.withUnsafeBytes { raw in
    for row in 0..<height { memcpy(base + row * stride, raw.baseAddress! + row * width * 4, width * 4) }
  }
}

func bytes(_ buffer: CVPixelBuffer) -> Data {
  CVPixelBufferLockBaseAddress(buffer, .readOnly)
  defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
  let base = CVPixelBufferGetBaseAddress(buffer)!
  let stride = CVPixelBufferGetBytesPerRow(buffer)
  var out = Data(count: frameBytes)
  out.withUnsafeMutableBytes { raw in
    for row in 0..<height { memcpy(raw.baseAddress! + row * width * 4, base + row * stride, width * 4) }
  }
  return out
}

func time(_ index: Int) -> CMTime { CMTime(value: CMTimeValue(index), timescale: 600) }

@available(macOS 15.4, *)
func process(_ processor: VTFrameProcessor, _ parameters: VTFrameProcessorParameters) {
  let done = DispatchSemaphore(value: 0)
  var failure: Error?
  processor.process(parameters: parameters) { _, error in
    failure = error
    done.signal()
  }
  done.wait()
  if let error = failure { fail("the frame processor stopped: \(error.localizedDescription)") }
}

@available(macOS 15.4, *)
func run() {
  let stdin = FileHandle.standardInput
  let needBlur = (0..<count).contains { strength($0) > 0 }
  var blurProcessor: VTFrameProcessor?
  var blurConfig: VTMotionBlurConfiguration?
  if needBlur {
    guard VTMotionBlurConfiguration.isSupported,
          let config = VTMotionBlurConfiguration(frameWidth: width, frameHeight: height, usePrecomputedFlow: false,
                                                 qualityPrioritization: .quality, revision: VTMotionBlurConfiguration.defaultRevision)
    else { fail("motion blur is not supported on this Mac") }
    let processor = VTFrameProcessor()
    do { try processor.startSession(configuration: config) } catch { fail("motion blur could not start: \(error.localizedDescription)") }
    blurProcessor = processor
    blurConfig = config
  }
  var rateProcessor: VTFrameProcessor?
  var rateConfig: VTFrameRateConversionConfiguration?
  if factor > 1 && count > 1 {
    guard VTFrameRateConversionConfiguration.isSupported,
          let config = VTFrameRateConversionConfiguration(frameWidth: width, frameHeight: height, usePrecomputedFlow: false,
                                                          qualityPrioritization: .quality, revision: VTFrameRateConversionConfiguration.defaultRevision)
    else { fail("frame interpolation is not supported on this Mac") }
    let processor = VTFrameProcessor()
    do { try processor.startSession(configuration: config) } catch { fail("frame interpolation could not start: \(error.localizedDescription)") }
    rateProcessor = processor
    rateConfig = config
  }
  let sourceAttributes = (blurConfig?.sourcePixelBufferAttributes ?? rateConfig?.sourcePixelBufferAttributes) ?? [:]
  // A window of three source pictures (previous, current, next), read one ahead.
  var window: [CVPixelBuffer?] = [nil, nil, nil]
  func readPicture() -> CVPixelBuffer? {
    guard let data = readExactly(stdin, frameBytes) else { return nil }
    let buffer = makeBuffer(sourceAttributes)
    fill(buffer, data)
    return buffer
  }
  window[1] = readPicture()
  if window[1] == nil { fail("no pictures on stdin") }
  var previousOut: CVPixelBuffer?
  for index in 0..<count {
    window[2] = index + 1 < count ? readPicture() : nil
    if index + 1 < count && window[2] == nil { fail("stdin ended after \(index + 1) of \(count) pictures") }
    let current = window[1]!
    var shown = current
    let level = strength(index)
    if level > 0, let processor = blurProcessor, let config = blurConfig {
      let destination = makeBuffer(config.destinationPixelBufferAttributes)
      guard let source = VTFrameProcessorFrame(buffer: current, presentationTimeStamp: time(index)),
            let output = VTFrameProcessorFrame(buffer: destination, presentationTimeStamp: time(index)) else { fail("could not wrap a picture") }
      let next = window[2].flatMap { VTFrameProcessorFrame(buffer: $0, presentationTimeStamp: time(index + 1)) }
      let previous = window[0].flatMap { VTFrameProcessorFrame(buffer: $0, presentationTimeStamp: time(index - 1)) }
      guard let parameters = VTMotionBlurParameters(sourceFrame: source, nextFrame: next, previousFrame: previous,
                                                    nextOpticalFlow: nil, previousOpticalFlow: nil, motionBlurStrength: level,
                                                    submissionMode: .sequential, destinationFrame: output)
      else { fail("motion blur refused picture \(index)") }
      process(processor, parameters)
      shown = destination
    }
    // In-betweens from the picture before to this one.
    if let before = previousOut, let processor = rateProcessor, let config = rateConfig {
      let phases = (1..<factor).map { Float($0) / Float(factor) }
      let outputs = phases.map { _ in makeBuffer(config.destinationPixelBufferAttributes) }
      guard let source = VTFrameProcessorFrame(buffer: before, presentationTimeStamp: time(index - 1)),
            let next = VTFrameProcessorFrame(buffer: shown, presentationTimeStamp: time(index)) else { fail("could not wrap a picture") }
      let frames = outputs.enumerated().map { VTFrameProcessorFrame(buffer: $0.element, presentationTimeStamp: time(index - 1))! }
      guard let parameters = VTFrameRateConversionParameters(sourceFrame: source, nextFrame: next, opticalFlow: nil,
                                                             interpolationPhase: phases, submissionMode: .sequential,
                                                             destinationFrames: frames)
      else { fail("frame interpolation refused picture \(index)") }
      process(processor, parameters)
      for output in outputs { writeAll(bytes(output)) }
    }
    writeAll(bytes(shown))
    previousOut = shown
    window[0] = window[1]
    window[1] = window[2]
  }
  blurProcessor?.endSession()
  rateProcessor?.endSession()
}

if #available(macOS 15.4, *) {
  run()
} else {
  fail("kino-frames needs macOS 15.4 or later (this Mac has \(osVersion()))")
}

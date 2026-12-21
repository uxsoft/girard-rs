import Foundation
import GirardKit
import UIKit

/// Readies a picture for the computer: at most 2000 px on its long side,
/// as JPEG (the computer scales down larger ones), so four fit in one message with room to spare.
enum PhotoPrep {
    /// What the computer takes with one message or ticket.
    static let maxImages = 4
    static let maxSide: CGFloat = 2000
    static let quality: CGFloat = 0.8

    /// The picture in `data` (any format UIKit reads), downsized.
    static func upload(from data: Data) async -> PickedPhoto? {
        await Task.detached(priority: .userInitiated) { () -> PickedPhoto? in
            guard let image = UIImage(data: data) else { return nil }
            return prepared(image)
        }.value
    }

    /// A photo just taken.
    static func upload(from image: UIImage) async -> PickedPhoto? {
        nonisolated(unsafe) let image = image
        return await Task.detached(priority: .userInitiated) { prepared(image) }.value
    }

    private static func prepared(_ image: UIImage) -> PickedPhoto? {
        let pixels = CGSize(width: image.size.width * image.scale, height: image.size.height * image.scale)
        let longest = max(pixels.width, pixels.height)
        guard longest > 0 else { return nil }
        let factor = min(1, maxSide / longest)
        let size = CGSize(width: (pixels.width * factor).rounded(), height: (pixels.height * factor).rounded())
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        // Drawing also applies the photo's orientation.
        let resized = UIGraphicsImageRenderer(size: size, format: format).image { _ in
            image.draw(in: CGRect(origin: .zero, size: size))
        }
        guard let jpeg = resized.jpegData(compressionQuality: quality) else { return nil }
        return PickedPhoto(upload: ImageUpload(mime: "image/jpeg", data: jpeg))
    }
}

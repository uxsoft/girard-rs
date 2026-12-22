import PhotosUI
import SwiftUI
import UIKit

/// Adds pictures from the library or the camera, downsized, up to `remaining`.
struct AddPhotoButton<Label: View>: View {
    let remaining: Int
    let add: (PickedPhoto) -> Void
    @ViewBuilder let label: () -> Label
    @State private var picking = false
    @State private var shooting = false
    @State private var items: [PhotosPickerItem] = []

    var body: some View {
        Menu {
            Button("Photo Library", systemImage: "photo.on.rectangle") { picking = true }
            if UIImagePickerController.isSourceTypeAvailable(.camera) {
                Button("Take Photo", systemImage: "camera") { shooting = true }
            }
        } label: {
            label()
        }
        .disabled(remaining <= 0)
        .photosPicker(
            isPresented: $picking, selection: $items, maxSelectionCount: max(remaining, 1), matching: .images,
            preferredItemEncoding: .compatible)
        .onChange(of: items) { _, picked in
            guard !picked.isEmpty else { return }
            items = []
            Task {
                for item in picked.prefix(remaining) {
                    if let data = try? await item.loadTransferable(type: Data.self),
                        let photo = await PhotoPrep.upload(from: data)
                    {
                        add(photo)
                    }
                }
            }
        }
        .fullScreenCover(isPresented: $shooting) {
            CameraPicker { image in
                Task {
                    if let photo = await PhotoPrep.upload(from: image) {
                        add(photo)
                    }
                }
            }
            .ignoresSafeArea()
        }
    }
}

/// The camera, for one photo.
struct CameraPicker: UIViewControllerRepresentable {
    let taken: (UIImage) -> Void
    @Environment(\.dismiss) private var dismiss

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIImagePickerController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let parent: CameraPicker

        init(_ parent: CameraPicker) { self.parent = parent }

        func imagePickerController(
            _ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            if let image = info[.originalImage] as? UIImage {
                parent.taken(image)
            }
            parent.dismiss()
        }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
            parent.dismiss()
        }
    }
}

/// A picture's thumbnail, with a remove button when `remove` is given.
struct PhotoThumb: View {
    let data: Data?
    var size: CGFloat = 56
    var remove: (() -> Void)?

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Group {
                if let data, let image = UIImage(data: data) {
                    Image(uiImage: image).resizable().scaledToFill()
                } else {
                    Theme.secondary.overlay { ProgressView() }
                }
            }
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Theme.border))
            if let remove {
                Button(action: remove) {
                    Image(systemName: "xmark.circle.fill")
                        .symbolRenderingMode(.palette)
                        .foregroundStyle(.white, .black.opacity(0.7))
                        .font(.system(size: 20))
                        .frame(width: 32, height: 32)
                        .contentShape(Rectangle())
                }
                .offset(x: 10, y: -10)
                .accessibilityLabel("Remove picture")
            }
        }
        .padding(.top, remove == nil ? 0 : 8)
        .padding(.trailing, remove == nil ? 0 : 8)
    }
}

/// The pictures picked so far, each removable.
struct PickedPhotosRow: View {
    @Binding var photos: [PickedPhoto]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(photos) { photo in
                    PhotoThumb(data: photo.upload.data) {
                        photos.removeAll { $0.id == photo.id }
                    }
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(photos.count == 1 ? "1 picture" : "\(photos.count) pictures")
    }
}

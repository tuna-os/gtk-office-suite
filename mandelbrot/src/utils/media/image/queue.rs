use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    future::IntoFuture,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::Duration,
};

use futures_util::future::{BoxFuture, LocalBoxFuture};
use gtk::{gdk, glib, prelude::*};
use matrix_sdk::{
    Client,
    media::{MediaRequestParameters, UniqueKey},
};
use tokio::sync::broadcast;
use tracing::{debug, warn};

use super::{Image, ImageDecoderSource, ImageError, texture_cache::ByteLru};
use crate::{
    spawn, spawn_tokio,
    utils::{
        File,
        matrix::media_content,
        media::{FrameDimensions, MediaFileError},
    },
};

/// The default image request queue.
pub(crate) static IMAGE_QUEUE: LazyLock<ImageRequestQueue> = LazyLock::new(ImageRequestQueue::new);

/// The default limit of the [`ImageRequestQueue`], aka the maximum number of
/// concurrent image requests.
const DEFAULT_QUEUE_LIMIT: usize = 20;
/// The maximum number of retries for a single request.
const MAX_REQUEST_RETRY_COUNT: u8 = 2;
/// The maximum memory used by the decoded images that are kept after their
/// request completed, 64 MiB.
const TEXTURE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// The time after which a request is considered to be stalled, 10
/// seconds.
const STALLED_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// A queue for image requests.
///
/// This implements the following features:
/// - Limit the number of concurrent requests,
/// - Prioritize requests according to their importance,
/// - Avoid duplicate requests,
/// - Keep the last downloaded still images, to not decode them again,
/// - Watch requests that fail with I/O errors to:
///   - Reinsert them at the end of the queue to retry them later,
///   - Reduce the pool capacity temporarily to avoid more similar errors and
///     let the system recover.
/// - Watch requests that take too long to:
///   - Log them,
///   - Ignore them in the count of ongoing requests.
pub(crate) struct ImageRequestQueue {
    inner: Arc<Mutex<ImageRequestQueueInner>>,
}

struct ImageRequestQueueInner {
    /// The current limit of the ongoing requests count.
    ///
    /// This may change if an error is encountered, to let the system recover.
    limit: usize,
    /// The image requests in the queue.
    requests: HashMap<ImageRequestId, ImageRequest>,
    /// The ongoing requests.
    ongoing: HashSet<ImageRequestId>,
    /// The stalled requests.
    stalled: HashSet<ImageRequestId>,
    /// The queue of requests with default priority.
    queue_default: VecDeque<ImageRequestId>,
    /// The queue of requests with low priority.
    queue_low: VecDeque<ImageRequestId>,
    /// The decoded still images of completed downloads.
    textures: TextureCache,
}

/// The decoded still images of completed downloads, per requested dimensions.
struct TextureCache(ByteLru<(ImageRequestId, Option<FrameDimensions>), gdk::Texture>);

impl TextureCache {
    /// Construct an empty cache holding at most `max_bytes`.
    fn new(max_bytes: usize) -> Self {
        Self(ByteLru::new(max_bytes))
    }

    /// The image that was decoded for the given request, if it was kept.
    fn get(
        &mut self,
        request_id: &ImageRequestId,
        dimensions: Option<FrameDimensions>,
    ) -> Option<Image> {
        self.0
            .get(&(request_id.clone(), dimensions))
            .map(Image::Still)
    }

    /// Keep the result of the given request, if it can be reused.
    ///
    /// Failures are not kept, so they are tried again. Neither are animated
    /// images, which hold a decoder, nor local files, which can change.
    fn keep(
        &mut self,
        request_id: &ImageRequestId,
        dimensions: Option<FrameDimensions>,
        result: &Result<Image, ImageError>,
    ) {
        let (ImageRequestId::Download(_), Ok(Image::Still(texture))) = (request_id, result) else {
            return;
        };

        // An estimate, most textures use 4 bytes per pixel.
        let size = usize::try_from(texture.width())
            .unwrap_or_default()
            .saturating_mul(usize::try_from(texture.height()).unwrap_or_default())
            .saturating_mul(4);

        self.0
            .insert((request_id.clone(), dimensions), texture.clone(), size);
    }
}

impl ImageRequestQueue {
    /// Construct an empty `ImageRequestQueue` with the default settings.
    fn new() -> Self {
        Self {
            inner: Mutex::new(ImageRequestQueueInner {
                limit: DEFAULT_QUEUE_LIMIT,
                requests: Default::default(),
                ongoing: Default::default(),
                stalled: Default::default(),
                queue_default: Default::default(),
                queue_low: Default::default(),
                textures: TextureCache::new(TEXTURE_CACHE_MAX_BYTES),
            })
            .into(),
        }
    }

    /// Get a mutable copy of the inner data.
    fn inner(&self) -> MutexGuard<'_, ImageRequestQueueInner> {
        self.inner.lock().expect("Mutex should not be poisoned")
    }

    /// Add a request to download an image.
    ///
    /// If another request for the same image already exists, this will reuse
    /// the same request.
    pub(crate) fn add_download_request(
        &self,
        client: Client,
        settings: MediaRequestParameters,
        dimensions: Option<FrameDimensions>,
        priority: ImageRequestPriority,
    ) -> ImageRequestHandle {
        self.inner()
            .add_download_request(client, settings, dimensions, priority)
    }

    /// Add a request to load an image from a file.
    ///
    /// If another request for the same file already exists, this will reuse the
    /// same request.
    pub(crate) fn add_file_request(
        &self,
        file: File,
        dimensions: Option<FrameDimensions>,
    ) -> ImageRequestHandle {
        self.inner().add_file_request(file, dimensions)
    }

    /// Forget the decoded images of completed requests.
    pub(crate) fn clear_cache(&self) {
        self.inner().textures.0.clear();
    }

    /// Mark the request with the given ID as stalled.
    fn mark_as_stalled(&self, request_id: ImageRequestId) {
        self.inner().mark_as_stalled(request_id);
    }

    /// Retry the request with the given ID.
    ///
    /// If `lower_limit` is `true`, we will also lower the limit of the queue.
    fn retry_request(&self, request_id: &ImageRequestId, lower_limit: bool) {
        self.inner().retry_request(request_id, lower_limit);
    }

    /// Remove the request with the given ID.
    fn remove_request(&self, request_id: &ImageRequestId) {
        self.inner().remove_request(request_id);
    }
}

impl ImageRequestQueueInner {
    /// Whether we have reache the current limit of concurrent requests.
    fn is_limit_reached(&self) -> bool {
        self.ongoing.len() >= self.limit
    }

    /// Add the given request to the queue.
    fn queue_request(&mut self, request_id: ImageRequestId, request: ImageRequest) {
        let is_limit_reached = self.is_limit_reached();
        if !is_limit_reached || request.priority == ImageRequestPriority::High {
            // Spawn the request right away.
            self.ongoing.insert(request_id.clone());
            request.spawn();
        } else {
            // Queue the request.
            let queue = if request.priority == ImageRequestPriority::Default {
                &mut self.queue_default
            } else {
                &mut self.queue_low
            };

            queue.push_back(request_id.clone());
        }
        self.requests.insert(request_id, request);
    }

    /// Add the given image request.
    ///
    /// If another request for the same image already exists, this will reuse
    /// the same request.
    fn add_request(
        &mut self,
        inner: ImageLoaderRequest,
        priority: ImageRequestPriority,
    ) -> ImageRequestHandle {
        let request_id = inner.source.request_id();

        // If the image was decoded already, use it.
        if let Some(image) = self.textures.get(&request_id, inner.dimensions) {
            return ImageRequestHandle::ready(Ok(image));
        }

        // If the request already exists, use the existing one.
        if let Some(request) = self.requests.get(&request_id) {
            let result_receiver = request.result_sender.subscribe();
            return ImageRequestHandle::new(result_receiver);
        }

        // Build and add the request.
        let (request, result_receiver) = ImageRequest::new(inner, priority);

        self.queue_request(request_id.clone(), request);

        ImageRequestHandle::new(result_receiver)
    }

    /// Add a request to download an image.
    ///
    /// If another request for the same image already exists, this will reuse
    /// the same request.
    fn add_download_request(
        &mut self,
        client: Client,
        settings: MediaRequestParameters,
        dimensions: Option<FrameDimensions>,
        priority: ImageRequestPriority,
    ) -> ImageRequestHandle {
        self.add_request(
            ImageLoaderRequest {
                source: ImageRequestSource::Download(DownloadRequest { client, settings }),
                dimensions,
            },
            priority,
        )
    }

    /// Add a request to load an image from a file.
    ///
    /// If another request for the same file already exists, this will reuse the
    /// same request.
    fn add_file_request(
        &mut self,
        file: File,
        dimensions: Option<FrameDimensions>,
    ) -> ImageRequestHandle {
        // Always use high priority because file requests should always be for
        // previewing a local image.
        self.add_request(
            ImageLoaderRequest {
                source: ImageRequestSource::File(file),
                dimensions,
            },
            ImageRequestPriority::High,
        )
    }

    /// Mark the request with the given ID as stalled.
    fn mark_as_stalled(&mut self, request_id: ImageRequestId) {
        self.ongoing.remove(&request_id);
        self.stalled.insert(request_id);

        self.spawn_next();
    }

    /// Retry the request with the given ID.
    ///
    /// If `lower_limit` is `true`, we will also lower the limit of the queue.
    fn retry_request(&mut self, request_id: &ImageRequestId, lower_limit: bool) {
        self.ongoing.remove(request_id);

        if lower_limit {
            // Only one request at a time until the problem is likely fixed.
            self.limit = 1;
        }

        let is_limit_reached = self.is_limit_reached();

        match self.requests.get_mut(request_id) {
            Some(request) => {
                request.retries_count += 1;

                // For fairness, only re-spawn the request right away if there is no other
                // request waiting with a priority higher or equal to this one.
                let can_spawn_request = if request.priority == ImageRequestPriority::High {
                    true
                } else {
                    !is_limit_reached
                        && self.queue_default.is_empty()
                        && (request.priority == ImageRequestPriority::Default
                            || self.queue_low.is_empty())
                };

                if can_spawn_request {
                    // Re-spawn the request right away.
                    self.ongoing.insert(request_id.clone());
                    request.spawn();
                } else {
                    // Queue the request.
                    let queue = if request.priority == ImageRequestPriority::Default {
                        &mut self.queue_default
                    } else {
                        &mut self.queue_low
                    };

                    queue.push_back(request_id.clone());
                }
            }
            None => {
                // This should not happen.
                warn!("Could not find request {request_id} to retry");
            }
        }

        self.spawn_next();
    }

    /// Remove the request with the given ID.
    fn remove_request(&mut self, request_id: &ImageRequestId) {
        self.ongoing.remove(request_id);
        self.stalled.remove(request_id);
        self.queue_default.retain(|id| id != request_id);
        self.queue_low.retain(|id| id != request_id);
        self.requests.remove(request_id);

        self.spawn_next();
    }

    /// Spawn as many requests as possible.
    fn spawn_next(&mut self) {
        while !self.is_limit_reached() {
            let Some(request_id) = self
                .queue_default
                .pop_front()
                .or_else(|| self.queue_low.pop_front())
            else {
                // No request to spawn.
                return;
            };
            let Some(request) = self.requests.get(&request_id) else {
                // The queues and requests are out of sync, this should not happen.
                warn!("Missing image request {request_id}");
                continue;
            };

            self.ongoing.insert(request_id.clone());
            request.spawn();
        }

        // If there are no ongoing requests, restore the limit to its default value.
        if self.ongoing.is_empty() {
            self.limit = DEFAULT_QUEUE_LIMIT;
        }
    }
}

/// A request for an image.
struct ImageRequest {
    /// The request to the image loader.
    inner: ImageLoaderRequest,
    /// The priority of the request.
    priority: ImageRequestPriority,
    /// The sender of the channel to use to send the result.
    result_sender: broadcast::Sender<Result<Image, ImageError>>,
    /// The number of retries for this request.
    retries_count: u8,
    /// The handle for aborting the current task of this request.
    task_handle: Arc<Mutex<Option<glib::JoinHandle<()>>>>,
    /// The timeout source for marking this request as stalled.
    stalled_timeout_source: Arc<Mutex<Option<glib::SourceId>>>,
}

impl ImageRequest {
    /// Construct an image request with the given data and priority.
    fn new(
        inner: ImageLoaderRequest,
        priority: ImageRequestPriority,
    ) -> (Self, broadcast::Receiver<Result<Image, ImageError>>) {
        let (result_sender, result_receiver) = broadcast::channel(1);
        (
            Self {
                inner,
                priority,
                result_sender,
                retries_count: 0,
                task_handle: Default::default(),
                stalled_timeout_source: Default::default(),
            },
            result_receiver,
        )
    }

    /// Whether we can retry a request with the given retries count and after
    /// the given error.
    fn can_retry(retries_count: u8, error: ImageError) -> bool {
        // Retry if we have not the max retry count && if it's a glycin error.
        // We assume that the download requests have already been retried by the client.
        retries_count < MAX_REQUEST_RETRY_COUNT && error == ImageError::Unknown
    }

    /// Spawn this request.
    fn spawn(&self) {
        let inner = self.inner.clone();
        let result_sender = self.result_sender.clone();
        let retries_count = self.retries_count;
        let task_handle = self.task_handle.clone();
        let stalled_timeout_source = self.stalled_timeout_source.clone();

        glib::MainContext::default().spawn(async move {
            let task_handle_clone = task_handle.clone();

            let abort_handle = spawn!(async move{
                let request_id = inner.source.request_id();
                let dimensions = inner.dimensions;

                let stalled_timeout_source_clone = stalled_timeout_source.clone();
                let request_id_clone = request_id.clone();
                let source = glib::timeout_add_once(STALLED_REQUEST_TIMEOUT, move || {
                    // Drop the timeout source.
                    let _ = stalled_timeout_source_clone.lock().map(|mut s| s.take());

                    IMAGE_QUEUE.mark_as_stalled(request_id_clone.clone());
                    debug!(
                        "Request {request_id_clone} is taking longer than {} seconds, it is now marked as stalled",
                        STALLED_REQUEST_TIMEOUT.as_secs()
                    );
                });
                if let Ok(Some(source)) = stalled_timeout_source.lock().map(|mut s| s.replace(source)) {
                    // This should not happen, but cancel the old timeout if we have one.
                    source.remove();
                }

                let result = inner.await;

                // Cancel the timeout.
                if let Ok(Some(source)) = stalled_timeout_source.lock().map(|mut s| s.take()) {
                    source.remove();
                }

                // Now that we have the result, do not offer to abort the task anymore.
                let _ = task_handle_clone.lock().map(|mut s| s.take());

                // If it is an error, maybe we can retry it.
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|error| Self::can_retry(retries_count, *error))
                {
                    // Lower the limit of the queue, it is likely that glycin cannot spawn a sandbox.
                    IMAGE_QUEUE.retry_request(&request_id, true);
                    return;
                }

                // Keep it before the request is removed, so it is not decoded again.
                IMAGE_QUEUE
                    .inner()
                    .textures
                    .keep(&request_id, dimensions, &result);

                // Send the result.
                spawn_tokio!(async move {
                    if let Err(error) = result_sender.send(result) {
                        warn!("Could not send result of image request {request_id}: {error}");
                    }

                    IMAGE_QUEUE.remove_request(&request_id);
                });
            });


            if let Ok(Some(handle)) = task_handle.lock().map(|mut s| s.replace(abort_handle)) {
                // This should not happen, but cancel the old task if we have one.
                handle.abort();
            }
        });
    }
}

impl Drop for ImageRequest {
    fn drop(&mut self) {
        if let Ok(Some(source)) = self.stalled_timeout_source.lock().map(|mut s| s.take()) {
            source.remove();
        }
        if let Ok(Some(handle)) = self.task_handle.lock().map(|mut s| s.take()) {
            handle.abort();

            // Broadcast that the request was aborted.
            let request_id = self.inner.source.request_id();
            debug!("Image request {request_id} was aborted");

            let result_sender = self.result_sender.clone();
            spawn_tokio!(async move {
                if let Err(error) = result_sender.send(Err(ImageError::Aborted)) {
                    warn!("Could not send aborted error for image request {request_id}: {error}");
                }
            });
        }
    }
}

/// A request to download an image.
#[derive(Clone)]
struct DownloadRequest {
    /// The Matrix client to use to make the request.
    client: Client,
    /// The settings of the request.
    settings: MediaRequestParameters,
}

impl IntoFuture for DownloadRequest {
    type Output = Result<ImageDecoderSource, MediaFileError>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        let Self {
            client, settings, ..
        } = self;

        Box::pin(async move {
            let media = client.media();
            let data = spawn_tokio!(async move { media_content(&media, &settings).await })
                .await
                .expect("task should not be aborted")
                .map_err(MediaFileError::from)?;

            let file = ImageDecoderSource::with_bytes(data).await?;

            Ok(file)
        })
    }
}

/// A request to the image loader.
#[derive(Clone)]
struct ImageLoaderRequest {
    /// The source of the image data.
    source: ImageRequestSource,
    /// The dimensions to request.
    dimensions: Option<FrameDimensions>,
}

impl IntoFuture for ImageLoaderRequest {
    type Output = Result<Image, ImageError>;
    type IntoFuture = LocalBoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            // Load the data from the source.
            let source = self.source.try_into_decoder_source().await?;

            // Decode the image from the data.
            source.decode_image(self.dimensions).await
        })
    }
}

/// The source for an image request.
#[derive(Clone)]
enum ImageRequestSource {
    /// The image must be downloaded from the media cache or the server.
    Download(DownloadRequest),
    /// The image is in the given file.
    File(File),
}

impl ImageRequestSource {
    /// The ID of the image request with this source.
    fn request_id(&self) -> ImageRequestId {
        match self {
            Self::Download(download_request) => {
                ImageRequestId::Download(download_request.settings.unique_key())
            }
            Self::File(file) => ImageRequestId::File(file.path().expect("file should have a path")),
        }
    }

    /// Try to download the image, if necessary.
    async fn try_into_decoder_source(self) -> Result<ImageDecoderSource, ImageError> {
        match self {
            Self::Download(download_request) => {
                // Download the image.
                Ok(download_request
                    .await
                    .inspect_err(|error| warn!("Could not retrieve image: {error}"))?)
            }
            Self::File(data) => Ok(data.into()),
        }
    }
}

/// A unique identifier for an image request.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
enum ImageRequestId {
    /// The identifier for a download request.
    Download(String),
    /// The identifier for a file request.
    File(PathBuf),
}

impl fmt::Display for ImageRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Download(id) => id.fmt(f),
            Self::File(path) => path.to_string_lossy().fmt(f),
        }
    }
}

/// The priority of an image request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ImageRequestPriority {
    /// The highest priority.
    ///
    /// A request with this priority will be spawned right away and will not be
    /// limited by the capacity of the pool.
    ///
    /// Should be used for images presented in the image viewer, the user avatar
    /// in the account settings or the room avatar in the room details.
    High,
    /// The default priority.
    ///
    /// Should be used for images in messages in the room history, or in the
    /// media history.
    #[default]
    Default,
    /// The lowest priority.
    ///
    /// Should be used for avatars in the sidebar, the room history or the
    /// members list.
    Low,
}

/// A handle for `await`ing an image request.
pub(crate) struct ImageRequestHandle {
    receiver: broadcast::Receiver<Result<Image, ImageError>>,
}

impl ImageRequestHandle {
    /// Construct a new `ImageRequestHandle` with the given request ID.
    fn new(receiver: broadcast::Receiver<Result<Image, ImageError>>) -> Self {
        Self { receiver }
    }

    /// Construct a handle for a result that is already known.
    fn ready(result: Result<Image, ImageError>) -> Self {
        let (sender, receiver) = broadcast::channel(1);
        // Cannot fail, we hold the receiver.
        let _ = sender.send(result);

        Self::new(receiver)
    }
}

impl IntoFuture for ImageRequestHandle {
    type Output = Result<Image, ImageError>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        let mut receiver = self.receiver;
        Box::pin(async move {
            let handle = spawn_tokio!(async move { receiver.recv().await });
            match handle.await.expect("task was not aborted") {
                Ok(Ok(image)) => Ok(image),
                Ok(err) => err,
                Err(error) => {
                    warn!("Could not load image: {error}");
                    Err(ImageError::Unknown)
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIMENSIONS: Option<FrameDimensions> = Some(FrameDimensions {
        width: 600,
        height: 400,
    });

    fn image() -> Image {
        Image::Still(
            gdk::MemoryTexture::new(
                2,
                2,
                gdk::MemoryFormat::R8g8b8a8,
                &glib::Bytes::from_owned(vec![0; 16]),
                8,
            )
            .upcast(),
        )
    }

    fn download(uri: &str) -> ImageRequestId {
        ImageRequestId::Download(uri.to_owned())
    }

    #[test]
    fn a_download_is_kept_per_dimensions() {
        let mut cache = TextureCache::new(1024);
        let id = download("mxc://example.org/invented");
        cache.keep(&id, DIMENSIONS, &Ok(image()));

        assert!(cache.get(&id, DIMENSIONS).is_some());
        assert!(cache.get(&id, None).is_none());
        assert!(
            cache
                .get(&download("mxc://example.org/other"), DIMENSIONS)
                .is_none()
        );
    }

    #[test]
    fn failures_and_local_files_are_not_kept() {
        let mut cache = TextureCache::new(1024);

        let failed = download("mxc://example.org/failed");
        cache.keep(&failed, DIMENSIONS, &Err(ImageError::Download));
        assert!(cache.get(&failed, DIMENSIONS).is_none());

        let file = ImageRequestId::File(PathBuf::from("/invented/picture.png"));
        cache.keep(&file, DIMENSIONS, &Ok(image()));
        assert!(cache.get(&file, DIMENSIONS).is_none());
    }
}

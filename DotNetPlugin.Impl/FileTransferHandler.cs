using System;
using System.IO;
using System.Net;
using System.Text;
using System.Web.Script.Serialization;

namespace DotNetPlugin
{
    /// <summary>
    /// Handles file transfers between VM and host relay server.
    /// </summary>
    public class FileTransferHandler
    {
        private readonly string _hostUrl;
        private readonly string _authToken;
        private readonly int _timeoutMs;
        private readonly JavaScriptSerializer _serializer = new JavaScriptSerializer();

        public FileTransferHandler(string hostUrl, string authToken, int timeoutMs = 60000)
        {
            _hostUrl = (hostUrl ?? string.Empty).Trim().TrimEnd('/');
            _authToken = authToken;
            _timeoutMs = timeoutMs;
        }

        /// <summary>
        /// Download a file from the host to the VM
        /// </summary>
        /// <param name="fileName">Name of the file on the host (in uploads directory)</param>
        /// <param name="destinationPath">Local path to save the file</param>
        /// <returns>True if successful</returns>
        public bool DownloadFile(string fileName, string destinationPath)
        {
            try
            {
                string url = $"{_hostUrl}/api/file/download/{Uri.EscapeDataString(fileName)}?token={Uri.EscapeDataString(_authToken)}";

                Console.WriteLine($"Downloading: {fileName}");

                var request = (HttpWebRequest)WebRequest.Create(url);
                request.Method = "GET";
                request.Timeout = _timeoutMs;
                request.ReadWriteTimeout = _timeoutMs;

                using (var response = (HttpWebResponse)request.GetResponse())
                {
                    if (response.StatusCode != HttpStatusCode.OK)
                    {
                        Console.WriteLine($"Download failed: {response.StatusCode}");
                        return false;
                    }

                    // Ensure directory exists
                    string directory = Path.GetDirectoryName(destinationPath);
                    if (!string.IsNullOrEmpty(directory) && !Directory.Exists(directory))
                    {
                        Directory.CreateDirectory(directory);
                    }

                    using (var responseStream = response.GetResponseStream())
                    using (var fileStream = File.Create(destinationPath))
                    {
                        byte[] buffer = new byte[81920]; // 80KB buffer
                        int bytesRead;
                        long totalBytes = 0;

                        while ((bytesRead = responseStream.Read(buffer, 0, buffer.Length)) > 0)
                        {
                            fileStream.Write(buffer, 0, bytesRead);
                            totalBytes += bytesRead;
                        }

                        Console.WriteLine($"Downloaded {totalBytes} bytes to {destinationPath}");
                    }
                }

                return true;
            }
            catch (WebException ex) when (ex.Response is HttpWebResponse httpResponse)
            {
                Console.WriteLine($"Download failed: {httpResponse.StatusCode} - {httpResponse.StatusDescription}");
                return false;
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Download error: {ex.Message}");
                return false;
            }
        }

        /// <summary>
        /// Upload a file from the VM to the host
        /// </summary>
        /// <param name="sourcePath">Local path of the file to upload</param>
        /// <param name="fileName">Name to save as on the host (in downloads directory)</param>
        /// <returns>True if successful</returns>
        public bool UploadFile(string sourcePath, string fileName)
        {
            try
            {
                if (!File.Exists(sourcePath))
                {
                    Console.WriteLine($"File not found: {sourcePath}");
                    return false;
                }

                byte[] fileData = File.ReadAllBytes(sourcePath);
                Console.WriteLine($"Uploading: {fileName} ({fileData.Length} bytes)");

                string url = $"{_hostUrl}/api/file/upload?name={Uri.EscapeDataString(fileName)}&token={Uri.EscapeDataString(_authToken)}";

                var request = (HttpWebRequest)WebRequest.Create(url);
                request.Method = "POST";
                request.ContentType = "application/octet-stream";
                request.ContentLength = fileData.Length;
                request.Timeout = _timeoutMs;
                request.ReadWriteTimeout = _timeoutMs;

                using (var stream = request.GetRequestStream())
                {
                    stream.Write(fileData, 0, fileData.Length);
                }

                using (var response = (HttpWebResponse)request.GetResponse())
                using (var reader = new StreamReader(response.GetResponseStream()))
                {
                    string responseJson = reader.ReadToEnd();
                    Console.WriteLine($"Upload response: {response.StatusCode} - {responseJson}");
                    return response.StatusCode == HttpStatusCode.OK;
                }
            }
            catch (WebException ex) when (ex.Response is HttpWebResponse httpResponse)
            {
                Console.WriteLine($"Upload failed: {httpResponse.StatusCode} - {httpResponse.StatusDescription}");
                return false;
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Upload error: {ex.Message}");
                return false;
            }
        }

        /// <summary>
        /// Upload raw bytes to the host
        /// </summary>
        /// <param name="data">Data to upload</param>
        /// <param name="fileName">Name to save as on the host</param>
        /// <returns>True if successful</returns>
        public bool UploadBytes(byte[] data, string fileName)
        {
            try
            {
                Console.WriteLine($"Uploading: {fileName} ({data.Length} bytes)");

                string url = $"{_hostUrl}/api/file/upload?name={Uri.EscapeDataString(fileName)}&token={Uri.EscapeDataString(_authToken)}";

                var request = (HttpWebRequest)WebRequest.Create(url);
                request.Method = "POST";
                request.ContentType = "application/octet-stream";
                request.ContentLength = data.Length;
                request.Timeout = _timeoutMs;
                request.ReadWriteTimeout = _timeoutMs;

                using (var stream = request.GetRequestStream())
                {
                    stream.Write(data, 0, data.Length);
                }

                using (var response = (HttpWebResponse)request.GetResponse())
                using (var reader = new StreamReader(response.GetResponseStream()))
                {
                    string responseJson = reader.ReadToEnd();
                    Console.WriteLine($"Upload response: {response.StatusCode} - {responseJson}");
                    return response.StatusCode == HttpStatusCode.OK;
                }
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Upload error: {ex.Message}");
                return false;
            }
        }

        /// <summary>
        /// List files available for download from host
        /// </summary>
        public string ListUploads()
        {
            try
            {
                string url = $"{_hostUrl}/api/file/uploads?token={Uri.EscapeDataString(_authToken)}";

                var request = (HttpWebRequest)WebRequest.Create(url);
                request.Method = "GET";
                request.Timeout = _timeoutMs;

                using (var response = (HttpWebResponse)request.GetResponse())
                using (var reader = new StreamReader(response.GetResponseStream()))
                {
                    return reader.ReadToEnd();
                }
            }
            catch (Exception ex)
            {
                return $"Error listing uploads: {ex.Message}";
            }
        }

        /// <summary>
        /// List files that have been downloaded from VM
        /// </summary>
        public string ListDownloads()
        {
            try
            {
                string url = $"{_hostUrl}/api/file/downloads?token={Uri.EscapeDataString(_authToken)}";

                var request = (HttpWebRequest)WebRequest.Create(url);
                request.Method = "GET";
                request.Timeout = _timeoutMs;

                using (var response = (HttpWebResponse)request.GetResponse())
                using (var reader = new StreamReader(response.GetResponseStream()))
                {
                    return reader.ReadToEnd();
                }
            }
            catch (Exception ex)
            {
                return $"Error listing downloads: {ex.Message}";
            }
        }
    }
}

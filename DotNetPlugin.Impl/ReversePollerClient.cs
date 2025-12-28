using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Reflection;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using DotNetPlugin.NativeBindings.SDK;

namespace DotNetPlugin
{
    /// <summary>
    /// Client that polls a remote relay server for commands to execute.
    /// Used for reverse-connect debugging where the VM initiates the connection.
    /// </summary>
    public class ReversePollerClient
    {
        private readonly string _hostUrl;
        private readonly string _clientId;
        private readonly string _authToken;
        private readonly Dictionary<string, MethodInfo> _commands;
        private readonly JavaScriptSerializer _serializer = new JavaScriptSerializer();

        private volatile bool _running;
        private Thread _pollThread;
        private int _pollIntervalMs = 500;
        private int _connectionTimeoutMs = 5000;
        private int _longPollTimeoutMs = 35000; // Server holds for 30s, add 5s buffer

        public bool IsRunning => _running;
        public string HostUrl => _hostUrl;
        public string ClientId => _clientId;

        public ReversePollerClient(string hostUrl, string authToken, Dictionary<string, MethodInfo> commands)
        {
            _hostUrl = (hostUrl ?? string.Empty).Trim().TrimEnd('/');
            _clientId = Environment.MachineName + "-" + Guid.NewGuid().ToString("N").Substring(0, 8);
            _authToken = authToken;
            _commands = commands;

            // Increase max connections for better performance
            ServicePointManager.DefaultConnectionLimit = 10;
            ServicePointManager.Expect100Continue = false;
        }

        /// <summary>
        /// Start polling the relay server for commands
        /// </summary>
        public void Start()
        {
            if (_running)
            {
                Console.WriteLine("Reverse poller is already running.");
                return;
            }

            _running = true;
            _pollThread = new Thread(PollLoop)
            {
                IsBackground = true,
                Name = "ReversePollerClient"
            };
            _pollThread.Start();

            Console.WriteLine($"Reverse poller started. Client ID: {_clientId}");
            Console.WriteLine($"Polling: {_hostUrl}");
        }

        /// <summary>
        /// Stop polling
        /// </summary>
        public void Stop()
        {
            if (!_running)
            {
                Console.WriteLine("Reverse poller is already stopped.");
                return;
            }

            _running = false;

            // Wait for thread to finish
            if (_pollThread != null && _pollThread.IsAlive)
            {
                _pollThread.Join(5000);
            }

            Console.WriteLine("Reverse poller stopped.");
        }

        private void PollLoop()
        {
            Console.WriteLine("Poll loop started");

            while (_running)
            {
                try
                {
                    var command = PollForCommand();

                    if (command != null && command.ContainsKey("commandId"))
                    {
                        string commandId = command["commandId"]?.ToString();
                        string method = command["method"]?.ToString();
                        var paramsObj = command.ContainsKey("params") ? command["params"] as Dictionary<string, object> : null;

                        Console.WriteLine($"Received command: {commandId} method={method}");

                        // Execute the command
                        var result = ExecuteCommand(method, paramsObj);

                        // Push result back
                        PushResult(commandId, result.Item1, result.Item2);
                    }
                }
                catch (WebException ex) when (ex.Status == WebExceptionStatus.Timeout)
                {
                    // Long-poll timeout is normal, continue
                    Debug.WriteLine("Poll timeout, continuing...");
                }
                catch (WebException ex) when (ex.Status == WebExceptionStatus.ConnectFailure)
                {
                    Console.WriteLine($"Connection failed: {ex.Message}. Retrying in 5 seconds...");
                    Thread.Sleep(5000);
                }
                catch (Exception ex)
                {
                    Console.WriteLine($"Poll error: {ex.Message}");
                    Thread.Sleep(_pollIntervalMs);
                }
            }

            Console.WriteLine("Poll loop ended");
        }

        private Dictionary<string, object> PollForCommand()
        {
            var pollRequest = new
            {
                action = "poll",
                clientId = _clientId,
                token = _authToken,
                capabilities = new[] { "debug", "file_upload", "file_download", "injection" }
            };

            string requestJson = _serializer.Serialize(pollRequest);

            var request = (HttpWebRequest)WebRequest.Create($"{_hostUrl}/api/poll");
            request.Method = "POST";
            request.ContentType = "application/json";
            request.Timeout = _longPollTimeoutMs;
            request.ReadWriteTimeout = _longPollTimeoutMs;

            byte[] data = Encoding.UTF8.GetBytes(requestJson);
            request.ContentLength = data.Length;

            using (var stream = request.GetRequestStream())
            {
                stream.Write(data, 0, data.Length);
            }

            using (var response = (HttpWebResponse)request.GetResponse())
            using (var reader = new StreamReader(response.GetResponseStream()))
            {
                string responseJson = reader.ReadToEnd();

                if (string.IsNullOrWhiteSpace(responseJson) || responseJson == "{}")
                {
                    return null; // No command pending
                }

                return _serializer.Deserialize<Dictionary<string, object>>(responseJson);
            }
        }

        private Tuple<object, bool> ExecuteCommand(string method, Dictionary<string, object> paramsObj)
        {
            try
            {
                if (method != "tools/call" || paramsObj == null)
                {
                    return Tuple.Create<object, bool>("Invalid command format", true);
                }

                string toolName = paramsObj.ContainsKey("name") ? paramsObj["name"]?.ToString() : null;
                var arguments = paramsObj.ContainsKey("arguments") ? paramsObj["arguments"] as Dictionary<string, object> : null;

                if (string.IsNullOrEmpty(toolName))
                {
                    return Tuple.Create<object, bool>("Missing tool name", true);
                }

                Console.WriteLine($"Executing tool: {toolName}");

                // Handle built-in Echo command
                if (toolName == "Echo")
                {
                    string message = arguments?.ContainsKey("message") == true ? arguments["message"]?.ToString() : "";
                    return Tuple.Create<object, bool>(new { content = new[] { new { type = "text", text = "hello " + message } } }, false);
                }

                // Look up the command in the registered commands
                if (!_commands.TryGetValue(toolName, out var methodInfo))
                {
                    return Tuple.Create<object, bool>($"Command '{toolName}' not found", true);
                }

                // Get parameter info for the method
                var parameters = methodInfo.GetParameters();
                var paramValues = new object[parameters.Length];

                for (int i = 0; i < parameters.Length; i++)
                {
                    var param = parameters[i];
                    string argName = param.Name;

                    if (arguments != null && arguments.ContainsKey(argName))
                    {
                        var argValue = arguments[argName];

                        // Handle arrays
                        if (param.ParameterType.IsArray && argValue != null)
                        {
                            var argList = argValue as System.Collections.IList;
                            if (argList != null)
                            {
                                var elementType = param.ParameterType.GetElementType();
                                var typedArray = Array.CreateInstance(elementType, argList.Count);
                                for (int j = 0; j < argList.Count; j++)
                                {
                                    typedArray.SetValue(Convert.ChangeType(argList[j], elementType), j);
                                }
                                paramValues[i] = typedArray;
                            }
                        }
                        else if (argValue != null)
                        {
                            paramValues[i] = Convert.ChangeType(argValue, param.ParameterType);
                        }
                    }
                    else if (param.IsOptional)
                    {
                        paramValues[i] = param.DefaultValue;
                    }
                    else
                    {
                        return Tuple.Create<object, bool>($"Required parameter '{argName}' is missing", true);
                    }
                }

                // Invoke the method
                var result = methodInfo.Invoke(null, paramValues);
                string resultText = result?.ToString() ?? "Command executed successfully";

                return Tuple.Create<object, bool>(new { content = new[] { new { type = "text", text = resultText } } }, false);
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Command execution error: {ex.Message}");
                return Tuple.Create<object, bool>($"Error: {ex.Message}", true);
            }
        }

        private void PushResult(string commandId, object result, bool isError)
        {
            try
            {
                var resultRequest = new
                {
                    action = "result",
                    commandId = commandId,
                    clientId = _clientId,
                    token = _authToken,
                    result = result,
                    isError = isError
                };

                string requestJson = _serializer.Serialize(resultRequest);

                var request = (HttpWebRequest)WebRequest.Create($"{_hostUrl}/api/result");
                request.Method = "POST";
                request.ContentType = "application/json";
                request.Timeout = _connectionTimeoutMs;

                byte[] data = Encoding.UTF8.GetBytes(requestJson);
                request.ContentLength = data.Length;

                using (var stream = request.GetRequestStream())
                {
                    stream.Write(data, 0, data.Length);
                }

                using (var response = (HttpWebResponse)request.GetResponse())
                {
                    Console.WriteLine($"Result pushed for command {commandId}: {response.StatusCode}");
                }
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Failed to push result: {ex.Message}");
            }
        }

        /// <summary>
        /// Report available tools/capabilities to the relay server
        /// </summary>
        public void ReportCapabilities()
        {
            try
            {
                var tools = new List<object>();
                foreach (var cmd in _commands)
                {
                    var attr = cmd.Value.GetCustomAttribute<CommandAttribute>();
                    if (attr == null || !ShouldIncludeCommand(attr))
                        continue;

                    tools.Add(BuildToolDefinition(cmd.Key, cmd.Value, attr));
                }

                tools.Add(BuildEchoDefinition());

                var request = new
                {
                    clientId = _clientId,
                    token = _authToken,
                    tools = tools
                };

                string requestJson = _serializer.Serialize(request);

                var httpRequest = (HttpWebRequest)WebRequest.Create($"{_hostUrl}/api/capabilities");
                httpRequest.Method = "POST";
                httpRequest.ContentType = "application/json";
                httpRequest.Timeout = _connectionTimeoutMs;

                byte[] data = Encoding.UTF8.GetBytes(requestJson);
                httpRequest.ContentLength = data.Length;

                using (var stream = httpRequest.GetRequestStream())
                {
                    stream.Write(data, 0, data.Length);
                }

                using (var response = (HttpWebResponse)httpRequest.GetResponse())
                {
                    Console.WriteLine($"Capabilities reported: {response.StatusCode}");
                }
            }
            catch (Exception ex)
            {
                Console.WriteLine($"Failed to report capabilities: {ex.Message}");
            }
        }

        private static bool ShouldIncludeCommand(CommandAttribute attribute)
        {
            if (!attribute.DebugOnly)
                return true;

            if (Debugger.IsAttached)
                return true;

            return Bridge.DbgIsDebugging() && Bridge.DbgValFromString("$pid") > 0;
        }

        private static object BuildToolDefinition(string commandName, MethodInfo methodInfo, CommandAttribute attribute)
        {
            var parameters = methodInfo.GetParameters();
            var properties = new Dictionary<string, object>();
            var required = new List<string>();

            foreach (var param in parameters)
            {
                string paramName = param.Name;
                string paramType = GetJsonSchemaType(param.ParameterType);
                string paramDescription = GetParamDescription(commandName, paramName);

                properties[paramName] = new
                {
                    type = paramType,
                    description = paramDescription
                };

                if (!param.IsOptional)
                    required.Add(paramName);
            }

            var description = attribute.MCPCmdDescription ?? $"Command: {commandName}";

            return new
            {
                name = commandName,
                description = description,
                inputSchema = new
                {
                    title = commandName,
                    description = description,
                    type = "object",
                    properties = properties,
                    required = required.ToArray()
                }
            };
        }

        private static object BuildEchoDefinition()
        {
            return new
            {
                name = "Echo",
                description = "Echoes the input back to the client.",
                inputSchema = new
                {
                    title = "Echo",
                    description = "Echoes the input back to the client.",
                    type = "object",
                    properties = new
                    {
                        message = new
                        {
                            type = "string"
                        }
                    },
                    required = new[] { "message" }
                }
            };
        }

        private static string GetParamDescription(string commandName, string paramName)
        {
            switch (paramName)
            {
                case "address":
                    return "Address to target with function (Example format: 0x12345678)";
                case "value":
                    return "value to pass to command (Example format: 100)";
                case "byteCount":
                    return "Count of how many bytes to request for (Example format: 100)";
                case "pfilepath":
                    return "File path (Example format: C:\\output.txt)";
                case "mode":
                    return "mode=[Comment | Label] (Example format: mode=Comment)";
                case "byteString":
                    return "Writes the provided Hex bytes .. .. (Example format: byteString=00 90 0F)";
                default:
                    return $"Parameter for {commandName}";
            }
        }

        private static string GetJsonSchemaType(Type type)
        {
            if (type == typeof(string))
                return "string";
            if (type == typeof(int) || type == typeof(long) || type == typeof(short) ||
                type == typeof(uint) || type == typeof(ulong) || type == typeof(ushort))
                return "integer";
            if (type == typeof(float) || type == typeof(double) || type == typeof(decimal))
                return "number";
            if (type == typeof(bool))
                return "boolean";
            if (type.IsArray)
                return "array";

            return "object";
        }
    }
}

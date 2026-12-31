//! Small English word lists behind the dynamic variables.
pub const FIRST_NAMES: &[&str] = &[
    "Ada", "Alan", "Amara", "Anika", "Arun", "Beatriz", "Bruno", "Carmen", "Chen", "Clara", "Dana", "Diego", "Elena", "Emil", "Farah", "Felix",
    "Gita", "Grace", "Hana", "Hugo", "Ines", "Ivan", "Jalen", "Jonas", "Kaia", "Kenji", "Laila", "Leon", "Mara", "Mateo", "Mina", "Nadia", "Nils",
    "Noor", "Omar", "Oskar", "Paula", "Pedro", "Priya", "Quinn", "Rafael", "Rina", "Sami", "Sofia", "Tariq", "Tessa", "Umar", "Vera", "Wanda",
    "Yusuf", "Zoe",
];
pub const LAST_NAMES: &[&str] = &[
    "Abbott", "Acosta", "Bakker", "Barros", "Becker", "Bishop", "Brandt", "Castillo", "Chandra", "Cole", "Delgado", "Dunn", "Eriksen", "Farouk",
    "Fischer", "Fontaine", "Garner", "Haddad", "Hansen", "Hughes", "Ibarra", "Iyer", "Jansen", "Keller", "Khan", "Kowalski", "Larsen", "Lindqvist",
    "Mercer", "Moreau", "Nakamura", "Novak", "Okafor", "Ortiz", "Patel", "Petrov", "Quintero", "Rahman", "Rossi", "Santos", "Schmidt", "Silva",
    "Tanaka", "Thorne", "Ueda", "Vargas", "Vogel", "Walsh", "Yilmaz", "Zhang",
];
pub const CITIES: &[&str] = &[
    "Amsterdam", "Auckland", "Bangalore", "Barcelona", "Bergen", "Bogota", "Boston", "Brisbane", "Brno", "Cairo", "Calgary", "Cordoba", "Dakar",
    "Denver", "Dublin", "Durban", "Florence", "Geneva", "Glasgow", "Hamburg", "Hanoi", "Helsinki", "Kyoto", "Lagos", "Lima", "Lisbon", "Lyon",
    "Madrid", "Manila", "Medellin", "Montreal", "Nagoya", "Nairobi", "Naples", "Osaka", "Oslo", "Perth", "Porto", "Quito", "Riga", "Rotterdam",
    "Salvador", "Santiago", "Seville", "Sofia", "Tallinn", "Tampere", "Toronto", "Valencia", "Zagreb",
];
pub const STREET_SUFFIXES: &[&str] = &[
    "Street", "Avenue", "Road", "Lane", "Drive", "Court", "Place", "Way", "Terrace", "Boulevard", "Crescent", "Close", "Walk", "Square",
];
pub const COUNTRIES: &[&str] = &[
    "AR|Argentina", "AT|Austria", "AU|Australia", "BE|Belgium", "BR|Brazil", "CA|Canada", "CH|Switzerland", "CL|Chile", "CN|China", "CO|Colombia",
    "CZ|Czechia", "DE|Germany", "DK|Denmark", "EG|Egypt", "ES|Spain", "FI|Finland", "FR|France", "GB|United Kingdom", "GH|Ghana", "GR|Greece",
    "HR|Croatia", "HU|Hungary", "ID|Indonesia", "IE|Ireland", "IN|India", "IS|Iceland", "IT|Italy", "JP|Japan", "KE|Kenya", "KR|South Korea",
    "MA|Morocco", "MX|Mexico", "MY|Malaysia", "NG|Nigeria", "NL|Netherlands", "NO|Norway", "NZ|New Zealand", "PE|Peru", "PH|Philippines", "PL|Poland",
    "PT|Portugal", "RO|Romania", "SE|Sweden", "SG|Singapore", "TH|Thailand", "TR|Turkey", "US|United States", "UY|Uruguay", "VN|Vietnam",
    "ZA|South Africa",
];
pub const LOCALES: &[&str] = &[
    "ar", "bg", "bn", "cs", "da", "de", "el", "en", "es", "et", "fa", "fi", "fr", "he", "hi", "hr", "hu", "id", "it", "ja", "ko", "lt", "lv", "ms",
    "nl", "no", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "sw", "ta", "th", "tr", "uk", "vi", "zh",
];
pub const WORDS: &[&str] = &[
    "anchor", "atlas", "beacon", "branch", "bridge", "bucket", "buffer", "cable", "canvas", "castle", "channel", "circle", "cloud", "compass",
    "copper", "corner", "crystal", "delta", "desert", "engine", "falcon", "feather", "forest", "fountain", "garden", "glacier", "granite", "harbor",
    "horizon", "island", "jacket", "journal", "lantern", "ladder", "marble", "meadow", "mirror", "mountain", "needle", "orbit", "orchard", "paper",
    "pebble", "pillar", "planet", "pocket", "prism", "quartz", "river", "rocket", "saddle", "signal", "silver", "spiral", "summit", "timber",
    "tunnel", "valley", "velvet", "violin", "window", "winter",
];
pub const LOREM: &[&str] = &[
    "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed", "do", "eiusmod", "tempor", "incididunt", "ut", "labore",
    "et", "dolore", "magna", "aliqua", "enim", "ad", "minim", "veniam", "quis", "nostrud", "exercitation", "ullamco", "laboris", "nisi", "aliquip",
    "ex", "ea", "commodo", "consequat", "duis", "aute", "irure", "in", "reprehenderit", "voluptate", "velit", "esse", "cillum", "eu", "fugiat",
    "nulla", "pariatur", "excepteur", "sint", "occaecat", "cupidatat", "non", "proident", "sunt", "culpa", "qui", "officia", "deserunt", "mollit",
    "anim", "id", "est", "laborum",
];
pub const ADJECTIVES: &[&str] = &[
    "agile", "amber", "ancient", "bold", "brave", "bright", "calm", "clever", "cosmic", "crisp", "dapper", "dusty", "eager", "early", "fancy",
    "fierce", "gentle", "giant", "golden", "hidden", "humble", "icy", "jolly", "keen", "lively", "lucky", "mellow", "mighty", "misty", "modest",
    "nimble", "noble", "open", "pale", "plucky", "proud", "quick", "quiet", "rapid", "rustic", "shiny", "silent", "sleek", "solid", "spare", "steady",
    "subtle", "sunny", "swift", "tidy", "vivid", "warm", "wild", "witty",
];
pub const NOUNS: &[&str] = &[
    "array", "bandwidth", "bus", "capacitor", "card", "circuit", "cluster", "command", "compiler", "cursor", "daemon", "driver", "feed", "firewall",
    "handler", "index", "interface", "kernel", "matrix", "microchip", "monitor", "network", "packet", "panel", "parser", "pipeline", "pixel", "port",
    "program", "protocol", "proxy", "queue", "router", "sensor", "server", "socket", "stream", "system", "thread", "token", "transmitter", "vector",
];
pub const VERBS: &[&str] = &[
    "back up|backing up", "bypass|bypassing", "calculate|calculating", "compress|compressing", "connect|connecting", "copy|copying",
    "debug|debugging", "deploy|deploying", "encrypt|encrypting", "generate|generating", "hack|hacking", "index|indexing", "input|inputting",
    "merge|merging", "navigate|navigating", "override|overriding", "parse|parsing", "program|programming", "quantify|quantifying", "reboot|rebooting",
    "synthesize|synthesizing", "transmit|transmitting", "validate|validating", "watch|watching",
];
pub const ABBREVIATIONS: &[&str] = &[
    "ADB", "AGP", "API", "ASCII", "CLI", "COM", "CSS", "DNS", "EXE", "FTP", "GB", "HDD", "HTTP", "IB", "IP", "JBOD", "JSON", "PCI", "PNG", "RAM",
    "RSS", "SAS", "SCSI", "SDD", "SMS", "SMTP", "SQL", "SSD", "SSL", "TCP", "THX", "UDP", "USB", "UTF", "XML", "XSS",
];
pub const COLORS: &[&str] = &[
    "amber", "aqua", "azure", "beige", "black", "blue", "bronze", "brown", "coral", "crimson", "cyan", "fuchsia", "gold", "gray", "green", "indigo",
    "ivory", "khaki", "lavender", "lime", "magenta", "maroon", "mint", "navy", "ochre", "olive", "orange", "orchid", "peach", "pink", "plum",
    "purple", "red", "rose", "salmon", "silver", "tan", "teal", "turquoise", "violet", "white", "yellow",
];
pub const DEPARTMENTS: &[&str] = &[
    "Automotive", "Baby", "Beauty", "Books", "Clothing", "Computers", "Electronics", "Furniture", "Games", "Garden", "Grocery", "Health", "Home",
    "Industrial", "Jewelry", "Kids", "Movies", "Music", "Outdoors", "Pets", "Shoes", "Sports", "Tools", "Toys",
];
pub const PRODUCT_ADJECTIVES: &[&str] = &[
    "Compact", "Durable", "Elegant", "Ergonomic", "Foldable", "Handcrafted", "Handmade", "Lightweight", "Modern", "Portable", "Practical", "Recycled",
    "Refined", "Rugged", "Sleek", "Smart", "Sturdy", "Tasty", "Vintage", "Eco-friendly",
];
pub const MATERIALS: &[&str] = &[
    "Aluminum", "Bamboo", "Bronze", "Ceramic", "Concrete", "Cork", "Cotton", "Glass", "Granite", "Leather", "Linen", "Marble", "Plastic", "Rubber",
    "Silk", "Steel", "Stone", "Wood", "Wool",
];
pub const PRODUCTS: &[&str] = &[
    "Backpack", "Ball", "Bench", "Bike", "Blanket", "Bottle", "Chair", "Chips", "Clock", "Desk", "Gloves", "Hat", "Keyboard", "Knife", "Lamp", "Mug",
    "Pants", "Pillow", "Shelf", "Shirt", "Shoes", "Table", "Towel", "Wallet", "Watch",
];
pub const COMPANY_SUFFIXES: &[&str] = &[
    "Inc", "LLC", "Group", "Ltd", "PLC", "GmbH", "Partners", "Holdings",
];
pub const PHRASE_ADJECTIVES: &[&str] = &[
    "Adaptive", "Automated", "Balanced", "Configurable", "Decentralized", "Distributed", "Extended", "Focused", "Integrated", "Managed", "Modular",
    "Networked", "Optimized", "Persistent", "Proactive", "Robust", "Seamless", "Streamlined", "Synchronized", "Versatile",
];
pub const PHRASE_DESCRIPTORS: &[&str] = &[
    "actuating", "analyzing", "asynchronous", "bifurcated", "bottom-line", "client-driven", "composite", "content-based", "context-sensitive",
    "dedicated", "dynamic", "fault-tolerant", "high-level", "holistic", "local", "modular", "real-time", "scalable", "stable", "zero-defect",
];
pub const PHRASE_NOUNS: &[&str] = &[
    "adapter", "alliance", "architecture", "benchmark", "capability", "collaboration", "database", "encoding", "framework", "function", "hierarchy",
    "hub", "infrastructure", "interface", "middleware", "model", "paradigm", "solution", "throughput", "toolset",
];
pub const BUZZ_VERBS: &[&str] = &[
    "accelerate", "aggregate", "benchmark", "cultivate", "deliver", "deploy", "empower", "enable", "engineer", "harness", "incubate", "leverage",
    "maximize", "monetize", "orchestrate", "productize", "redefine", "scale", "streamline", "transform",
];
pub const BUZZ_ADJECTIVES: &[&str] = &[
    "agile", "bleeding-edge", "cloud-native", "cross-platform", "customized", "end-to-end", "frictionless", "granular", "impactful", "intuitive",
    "next-generation", "proactive", "revolutionary", "scalable", "seamless", "sticky", "transparent", "turnkey", "value-added", "vertical",
];
pub const BUZZ_NOUNS: &[&str] = &[
    "action-items", "analytics", "architectures", "bandwidth", "channels", "communities", "convergence", "deliverables", "ecosystems", "experiences",
    "initiatives", "markets", "metrics", "networks", "platforms", "relationships", "schemas", "solutions", "synergies", "systems",
];
pub const DB_COLUMNS: &[&str] = &[
    "id", "title", "name", "email", "phone", "token", "group", "category", "password", "comment", "avatar", "status", "createdAt", "updatedAt",
];
pub const DB_TYPES: &[&str] = &[
    "int", "tinyint", "smallint", "mediumint", "bigint", "decimal", "float", "double", "real", "bit", "boolean", "serial", "date", "datetime",
    "timestamp", "time", "year", "char", "varchar", "text", "blob", "enum", "set", "geometry", "point",
];
pub const DB_COLLATIONS: &[&str] = &[
    "utf8_unicode_ci", "utf8_general_ci", "utf8_bin", "ascii_bin", "ascii_general_ci", "cp1250_bin", "cp1250_general_ci", "utf8mb4_general_ci",
];
pub const DB_ENGINES: &[&str] = &[
    "InnoDB", "MyISAM", "Memory", "CSV", "BLACKHOLE", "Archive",
];
pub const MONTHS: &[&str] = &[
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];
pub const WEEKDAYS: &[&str] = &[
    "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday",
];
pub const ACCOUNT_KINDS: &[&str] = &[
    "checking", "savings", "investment", "credit", "loan", "money-market", "auto", "home", "personal",
];
pub const TRANSACTION_TYPES: &[&str] = &[
    "deposit", "withdrawal", "payment", "invoice",
];
pub const CURRENCIES: &[&str] = &[
    "USD|US Dollar|$", "EUR|Euro|€", "GBP|Pound Sterling|£", "JPY|Yen|¥", "CNY|Yuan Renminbi|¥", "INR|Indian Rupee|₹", "CHF|Swiss Franc|CHF",
    "CAD|Canadian Dollar|$", "AUD|Australian Dollar|$", "BRL|Brazilian Real|R$", "KRW|Won|₩", "SEK|Swedish Krona|kr", "NOK|Norwegian Krone|kr",
    "PLN|Zloty|zł", "TRY|Turkish Lira|₺", "ZAR|Rand|R", "MXN|Mexican Peso|$", "NGN|Naira|₦",
];
pub const DOMAIN_SUFFIXES: &[&str] = &[
    "com", "net", "org", "info", "biz", "io", "dev", "name",
];
pub const DIRS: &[&str] = &[
    "bin", "boot", "etc", "home", "lib", "media", "mnt", "opt", "private", "srv", "tmp", "usr", "var",
];
pub const FILE_EXTS: &[&str] = &[
    "aac", "avi", "bin", "bmp", "csv", "dat", "deb", "dmg", "doc", "docx", "eot", "gif", "gz", "html", "iso", "jpg", "js", "json", "m4a", "mkv",
    "mov", "mp3", "mp4", "odt", "ogg", "otf", "pdf", "png", "ppt", "psd", "rar", "rtf", "svg", "tar", "tiff", "ttf", "txt", "wav", "webm", "webp",
    "woff", "xls", "xlsx", "xml", "yaml", "zip",
];
pub const COMMON_EXTS: &[&str] = &[
    "csv", "doc", "gif", "html", "jpg", "json", "mp3", "mp4", "pdf", "png", "txt", "xls", "zip",
];
pub const MIME_TYPES: &[&str] = &[
    "application/json", "application/xml", "application/pdf", "application/zip", "application/octet-stream", "application/javascript", "text/html",
    "text/plain", "text/csv", "text/css", "image/png", "image/jpeg", "image/gif", "image/svg+xml", "image/webp", "audio/mpeg", "audio/ogg",
    "video/mp4", "video/webm", "font/woff2", "multipart/form-data",
];
pub const JOB_DESCRIPTORS: &[&str] = &[
    "Lead", "Senior", "Junior", "Chief", "Principal", "Regional", "Global", "National", "Corporate", "Direct", "Central", "Associate",
];
pub const JOB_AREAS: &[&str] = &[
    "Accounts", "Branding", "Communications", "Data", "Design", "Factors", "Functionality", "Identity", "Infrastructure", "Marketing", "Mobility",
    "Operations", "Quality", "Research", "Security", "Solutions", "Usability", "Web",
];
pub const JOB_TYPES: &[&str] = &[
    "Administrator", "Agent", "Analyst", "Architect", "Assistant", "Consultant", "Coordinator", "Designer", "Developer", "Director", "Engineer",
    "Executive", "Manager", "Officer", "Planner", "Specialist", "Strategist", "Supervisor", "Technician",
];
pub const USER_AGENTS: &[&str] = &[
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{v}.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{v}.0.0.0 Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64; rv:{v}.0) Gecko/20100101 Firefox/{v}.0",
];

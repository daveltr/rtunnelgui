//! Well-known target ports: a label for the list and a connection string to copy.

use crate::model::Forward;

pub struct Service {
    pub name: &'static str,
    pub scheme: &'static str,
    /// Speaks HTTP, so "Open in browser" makes sense.
    pub web: bool,
}

const fn svc(name: &'static str, scheme: &'static str, web: bool) -> Option<Service> {
    Some(Service { name, scheme, web })
}

/// Guess from the target port (the service's own port, not the local bind port).
pub fn detect(port: u16) -> Option<Service> {
    match port {
        22 => svc("SSH", "ssh", false),
        80 | 3000 | 5173 | 8000 | 8080 | 8888 => svc("HTTP", "http", true),
        443 | 8443 => svc("HTTPS", "https", true),
        9200 => svc("Elasticsearch", "http", true),
        1433 => svc("SQL Server", "sqlserver", false),
        3306 => svc("MySQL", "mysql", false),
        5432 => svc("PostgreSQL", "postgresql", false),
        5672 => svc("RabbitMQ", "amqp", false),
        6379 => svc("Redis", "redis", false),
        27017 => svc("MongoDB", "mongodb", false),
        _ => None,
    }
}

/// `scheme://localhost:port` for a known service, as the local end of the tunnel sees it.
pub fn connection_string(f: &Forward) -> Option<String> {
    detect(f.target_port).map(|s| format!("{}://{}", s.scheme, f.local_addr()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{parse_ports, Group};
    use uuid::Uuid;

    #[test]
    fn detects_by_target_port_and_builds_string() {
        let g = Group { id: Uuid::new_v4(), name: "G".into(), ssh_host: "h".into(), ssh_port: None, identity: None, extra_opts: vec![], ports: parse_ports("15432:5432 4000").unwrap(), auto_start: false, auto_reconnect: false };
        let f = g.forwards();
        assert_eq!(connection_string(&f[0]).as_deref(), Some("postgresql://localhost:15432"));
        assert!(!detect(5432).unwrap().web && detect(8080).unwrap().web);
        assert!(connection_string(&f[1]).is_none()); // unknown port
    }
}

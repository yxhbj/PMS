//! RayStation ArchiveHeader XML parsing.
//!
//! Pure XML parsing from a RayStation backup `ArchiveHeader` document into the
//! typed archive summary. No fs, zip, SQLite, or CLI dependency.

use std::path::PathBuf;

use roxmltree::{Document, Node};

use crate::archive::{
    RayStationArchiveSummary, RayStationImagingSystemHeader, RayStationMachineHeader,
    RayStationPatientHeader, RayStationPayloadRef, RayStationPlanHeader, RayStationTemplateHeader,
};

pub fn parse_archive_header_text(header_text: &str) -> Result<RayStationArchiveSummary, String> {
    let document = Document::parse(header_text)
        .map_err(|error| format!("Failed to parse RayStation ArchiveHeader XML: {}", error))?;
    let file_header = document
        .descendants()
        .find(|node| {
            node.is_element()
                && node.has_tag_name("Node")
                && node.attribute("Type")
                    == Some("RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader")
        })
        .ok_or_else(|| {
            "RayStation ArchiveHeader does not contain FileArchiveHeader node.".to_string()
        })?;

    let mut summary = RayStationArchiveSummary {
        archive_path: PathBuf::new(),
        application_version: property_text(file_header, "ApplicationVersion").unwrap_or_default(),
        archive_type: property_text(file_header, "ArchiveType").unwrap_or_default(),
        patient: RayStationPatientHeader::default(),
        plans: Vec::new(),
        machine_summaries: Vec::new(),
        imaging_systems: Vec::new(),
        template_summaries: Vec::new(),
        payloads: Vec::new(),
    };

    let Some(data_sources) = list_property_node(file_header, "DataSources") else {
        return Ok(summary);
    };

    for item in element_children(data_sources).filter(|node| node.has_tag_name("Item")) {
        let Some(source_node) = element_children(item).find(|node| node.has_tag_name("Node"))
        else {
            continue;
        };
        let payload = RayStationPayloadRef {
            name: property_text(source_node, "Name").unwrap_or_default(),
            domain_model_id: property_text(source_node, "DomainModelId").unwrap_or_default(),
            internal_path: property_text(source_node, "InternalPath").unwrap_or_default(),
            dialect: property_text(source_node, "Dialect").unwrap_or_default(),
        };
        summary.payloads.push(payload);

        let Some(aggregates) = list_property_node(source_node, "Aggregates") else {
            continue;
        };
        for aggregate_item in element_children(aggregates).filter(|node| node.has_tag_name("Item"))
        {
            let Some(aggregate_node) =
                element_children(aggregate_item).find(|node| node.has_tag_name("Node"))
            else {
                continue;
            };
            match aggregate_node.attribute("Type") {
                Some("RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo") => {
                    summary.patient = parse_patient_header(aggregate_node);
                    summary.plans = parse_plan_headers(aggregate_node);
                }
                Some("RaySearch.CoreServices.ImportExport.Database.MachineHeaderInfo") => {
                    summary
                        .machine_summaries
                        .push(parse_machine_header(aggregate_node));
                }
                Some("RaySearch.CoreServices.ImportExport.Database.ImagingSystemHeaderInfo") => {
                    summary
                        .imaging_systems
                        .push(parse_imaging_system_header(aggregate_node));
                }
                Some("RaySearch.CoreServices.ImportExport.Database.MbsModelHeaderInfo") => {
                    summary
                        .template_summaries
                        .push(parse_template_header(aggregate_node, "MbsModel"));
                }
                Some(
                    "RaySearch.CoreServices.ImportExport.Database.ResponseParameterHeaderInfo",
                ) => {
                    summary
                        .template_summaries
                        .push(parse_template_header(aggregate_node, "ResponseParameter"));
                }
                Some("RaySearch.CoreServices.ImportExport.Database.TemplateMaterialHeaderInfo") => {
                    summary
                        .template_summaries
                        .push(parse_template_header(aggregate_node, "TemplateMaterial"));
                }
                Some("RaySearch.CoreServices.ImportExport.Database.MaterialHeaderInfo") => {
                    summary
                        .template_summaries
                        .push(parse_template_header(aggregate_node, "Material"));
                }
                _ => {}
            }
        }
    }

    Ok(summary)
}

fn parse_patient_header(node: Node<'_, '_>) -> RayStationPatientHeader {
    RayStationPatientHeader {
        display_name: property_text(node, "DisplayName").unwrap_or_default(),
        patient_id: property_text(node, "PatientID").unwrap_or_default(),
        gender: property_text(node, "Gender").unwrap_or_default(),
        date_of_birth: property_text(node, "DateOfBirth").unwrap_or_default(),
        body_site: property_text(node, "BodySite").unwrap_or_default(),
        physician: property_text(node, "Physician").unwrap_or_default(),
        family_name: property_text(node, "FamilyName").unwrap_or_default(),
        given_name: property_text(node, "GivenName").unwrap_or_default(),
    }
}

fn parse_plan_headers(node: Node<'_, '_>) -> Vec<RayStationPlanHeader> {
    let Some(plans_node) = list_property_node(node, "Plans") else {
        return Vec::new();
    };

    element_children(plans_node)
        .filter(|child| child.has_tag_name("Item"))
        .filter_map(|item| element_children(item).find(|child| child.has_tag_name("Node")))
        .map(|plan| RayStationPlanHeader {
            display_name: property_text(plan, "DisplayName").unwrap_or_default(),
            approval_status: property_text(plan, "ApprovalStatus").unwrap_or_default(),
            last_modified: property_text(plan, "LastModified").unwrap_or_default(),
            is_approved: property_text(plan, "IsApproved")
                .map(|value| value.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
        })
        .collect()
}

fn parse_machine_header(node: Node<'_, '_>) -> RayStationMachineHeader {
    RayStationMachineHeader {
        display_name: property_text(node, "DisplayName").unwrap_or_default(),
        machine_name: property_text(node, "MachineName").unwrap_or_default(),
        machine_type: property_text(node, "MachineType").unwrap_or_default(),
        version_timestamp: property_text(node, "VersionTimestamp").unwrap_or_default(),
        beam_qualities: list_property_texts(node, "BeamQualities"),
    }
}

fn parse_imaging_system_header(node: Node<'_, '_>) -> RayStationImagingSystemHeader {
    RayStationImagingSystemHeader {
        display_name: property_text(node, "DisplayName").unwrap_or_default(),
        imaging_system_name: property_text(node, "ImagingSystemName").unwrap_or_default(),
        modality: property_text(node, "Modality").unwrap_or_default(),
    }
}

fn parse_template_header(node: Node<'_, '_>, family: &str) -> RayStationTemplateHeader {
    RayStationTemplateHeader {
        family: family.to_string(),
        display_name: property_text(node, "DisplayName").unwrap_or_default(),
        is_template: property_text(node, "IsTemplate")
            .map(|value| value.eq_ignore_ascii_case("true"))
            .unwrap_or(false),
        gender: property_text(node, "Gender").unwrap_or_default(),
        model_version: property_text(node, "ModelVersion").unwrap_or_default(),
        type_id: property_text(node, "TypeId").unwrap_or_default(),
    }
}

fn property_text(node: Node<'_, '_>, name: &str) -> Option<String> {
    element_children(node)
        .find(|child| child.has_tag_name("Property") && child.attribute("Name") == Some(name))
        .and_then(|child| child.text())
        .map(|text| text.to_string())
}

fn list_property_node<'a>(node: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    element_children(node)
        .find(|child| child.has_tag_name("ListProperty") && child.attribute("Name") == Some(name))
}

fn list_property_texts(node: Node<'_, '_>, name: &str) -> Vec<String> {
    let Some(list_node) = list_property_node(node, name) else {
        return Vec::new();
    };

    element_children(list_node)
        .filter(|child| child.has_tag_name("Item"))
        .filter_map(list_item_text)
        .collect()
}

fn element_children<'a>(node: Node<'a, 'a>) -> impl Iterator<Item = Node<'a, 'a>> {
    node.children().filter(|child| child.is_element())
}

fn list_item_text(item: Node<'_, '_>) -> Option<String> {
    text_value(item).or_else(|| {
        element_children(item).find_map(|child| {
            if child.has_tag_name("Node") {
                text_value(child)
            } else if child.has_tag_name("Property") {
                text_value(child)
            } else {
                None
            }
        })
    })
}

fn text_value(node: Node<'_, '_>) -> Option<String> {
    node.text()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| text.to_string())
        .or_else(|| {
            property_text(node, "DisplayName")
                .or_else(|| property_text(node, "Name"))
                .or_else(|| property_text(node, "Value"))
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HEADER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Root>
  <Node Name="FileArchiveHeader" Type="RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader">
    <Property Name="ApplicationVersion">4.0.0.10</Property>
    <Property Name="ArchiveType">Patient</Property>
    <ListProperty Name="DataSources">
      <Item>
        <Node Name="DataSourceInfo" Type="RaySearch.CoreServices.ImportExport.Database.DataSourceInfo">
          <ListProperty Name="Aggregates">
            <Item>
              <Node Name="PatientHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo">
                <Property Name="DisplayName">IMRT Prostate Fallback Planning</Property>
                <Property Name="PatientID">20802968</Property>
                <Property Name="Gender">Other</Property>
                <Property Name="DateOfBirth">2013-06-27T22:00:00.0000000Z</Property>
                <Property Name="BodySite">Pelvic</Property>
                <Property Name="Physician">jand</Property>
                <Property Name="FamilyName">Fallback Planning</Property>
                <Property Name="GivenName">IMRT Prostate</Property>
                <ListProperty Name="Plans">
                  <Item>
                    <Node Name="PlanHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo">
                      <Property Name="DisplayName">9 Beam</Property>
                      <Property Name="ApprovalStatus">Approved</Property>
                      <Property Name="LastModified">2013-06-28T14:50:10.0000000Z</Property>
                      <Property Name="IsApproved">True</Property>
                    </Node>
                  </Item>
                </ListProperty>
              </Node>
            </Item>
          </ListProperty>
          <Property Name="Name">d558138e-ad56-414c-a741-50c77fe1238b</Property>
          <Property Name="DomainModelId">d558138e-ad56-414c-a741-50c77fe1238b</Property>
          <Property Name="Dialect">SQLite3</Property>
          <Property Name="InternalPath">d558138e-ad56-414c-a741-50c77fe1238b</Property>
        </Node>
      </Item>
      <Item>
        <Node Name="DataSourceInfo" Type="RaySearch.CoreServices.ImportExport.Database.DataSourceInfo">
          <ListProperty Name="Aggregates">
            <Item>
              <Node Name="MachineHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.MachineHeaderInfo">
                <Property Name="DisplayName">Varian 2100 CDR</Property>
                <Property Name="MachineName">Varian 2100 CDR</Property>
                                <Property Name="MachineType">LINAC</Property>
                                <Property Name="VersionTimestamp">2010-04-18 02:37:16</Property>
                                <ListProperty Name="BeamQualities">
                                    <Item>6X</Item>
                                </ListProperty>
              </Node>
            </Item>
            <Item>
              <Node Name="ImagingSystemHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.ImagingSystemHeaderInfo">
                <Property Name="DisplayName">Generic CT</Property>
                <Property Name="ImagingSystemName">Generic CT</Property>
                <Property Name="Modality">CT</Property>
              </Node>
            </Item>
          </ListProperty>
          <Property Name="Name">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
          <Property Name="DomainModelId">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
          <Property Name="Dialect">SQLite3</Property>
          <Property Name="InternalPath">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
        </Node>
      </Item>
    </ListProperty>
  </Node>
</Root>"#;

    const SAMPLE_HEADER_OLDER_BEAM_QUALITY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Root>
  <Node Name="FileArchiveHeader" Type="RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader">
    <Property Name="ApplicationVersion">3.0.0.253</Property>
    <Property Name="ArchiveType">Patient</Property>
    <ListProperty Name="DataSources">
      <Item>
        <Node Name="DataSourceInfo" Type="RaySearch.CoreServices.ImportExport.Database.DataSourceInfo">
          <ListProperty Name="Aggregates">
            <Item>
              <Node Name="PatientHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo">
                <Property Name="DisplayName">10</Property>
                <Property Name="PatientID">11</Property>
                <Property Name="Gender">Other</Property>
                <ListProperty Name="Plans">
                  <Item>
                    <Node Name="PlanHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo">
                      <Property Name="DisplayName">IMRT Prostate</Property>
                      <Property Name="ApprovalStatus">Approved</Property>
                      <Property Name="LastModified">2012-07-18T23:48:10.0000000Z</Property>
                      <Property Name="IsApproved">True</Property>
                    </Node>
                  </Item>
                </ListProperty>
              </Node>
            </Item>
          </ListProperty>
          <Property Name="Name">d558138e-ad56-414c-a741-50c77fe1238b</Property>
          <Property Name="DomainModelId">d558138e-ad56-414c-a741-50c77fe1238b</Property>
          <Property Name="Dialect">SQLite3</Property>
          <Property Name="InternalPath">d558138e-ad56-414c-a741-50c77fe1238b</Property>
        </Node>
      </Item>
      <Item>
        <Node Name="DataSourceInfo" Type="RaySearch.CoreServices.ImportExport.Database.DataSourceInfo">
          <ListProperty Name="Aggregates">
            <Item>
              <Node Name="MachineHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.MachineHeaderInfo">
                <Property Name="DisplayName">Varian 2100_1</Property>
                <Property Name="MachineName">Varian 2100_1</Property>
                <ListProperty Name="BeamQualities">
                  <Item>
                    <Node Name="BeamQualityHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.BeamQualityHeaderInfo">
                      <Property Name="DisplayName">6</Property>
                      <Property Name="Energy">6</Property>
                    </Node>
                  </Item>
                </ListProperty>
              </Node>
            </Item>
            <Item>
              <Node Name="ImagingSystemHeaderInfo" Type="RaySearch.CoreServices.ImportExport.Database.ImagingSystemHeaderInfo">
                <Property Name="DisplayName">Generic CT_1</Property>
                <Property Name="ImagingSystemName">Generic CT_1</Property>
                <Property Name="Modality">CT</Property>
              </Node>
            </Item>
          </ListProperty>
          <Property Name="Name">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
          <Property Name="DomainModelId">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
          <Property Name="Dialect">SQLite3</Property>
          <Property Name="InternalPath">a2f21f12-ba40-410f-8028-1b2283d7bd6f</Property>
        </Node>
      </Item>
    </ListProperty>
  </Node>
</Root>"#;

    #[test]
    fn parses_archive_header_summary() {
        let summary = parse_archive_header_text(SAMPLE_HEADER).unwrap();
        assert_eq!(summary.application_version, "4.0.0.10");
        assert_eq!(summary.archive_type, "Patient");
        assert_eq!(
            summary.patient.display_name,
            "IMRT Prostate Fallback Planning"
        );
        assert_eq!(summary.patient.patient_id, "20802968");
        assert_eq!(summary.plan_names(), vec!["9 Beam".to_string()]);
        assert_eq!(summary.machine_summaries[0].machine_name, "Varian 2100 CDR");
        assert_eq!(summary.machine_summaries[0].machine_type, "LINAC");
        assert_eq!(
            summary.machine_summaries[0].version_timestamp,
            "2010-04-18 02:37:16"
        );
        assert_eq!(
            summary.machine_summaries[0].beam_qualities,
            vec!["6X".to_string()]
        );
        assert_eq!(summary.imaging_systems[0].modality, "CT");
        assert_eq!(summary.payloads.len(), 2);
    }

    #[test]
    fn parses_nested_beam_quality_headers_from_older_archive() {
        let summary = parse_archive_header_text(SAMPLE_HEADER_OLDER_BEAM_QUALITY).unwrap();
        assert_eq!(summary.application_version, "3.0.0.253");
        assert_eq!(summary.patient.display_name, "10");
        assert_eq!(summary.machine_summaries[0].display_name, "Varian 2100_1");
        assert_eq!(
            summary.machine_summaries[0].beam_qualities,
            vec!["6".to_string()]
        );
    }
}

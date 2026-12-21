use liftgate_route_graph::{RouteGraph,ModelListing,Op,OpError,apply_graph_op};
use serde_json::{json,Value};
fn op(g:&mut RouteGraph,v:Value)->Result<(),OpError>{let op:Op=serde_json::from_value(v).unwrap();apply_graph_op(g,&op).map(|_|())}
fn cases(i:u8)->bool{
 let mut g=RouteGraph::builtin_default();
 let group=json!({"op":"set_model_group","name":" mix ","group":{"label":"show","members":[{"instance":"x","model":" mix "},{"instance":"y","model":" "},{"instance":"z","weight":4,"model":"desk"}]}});
 op(&mut g,group).unwrap();
 match i{
 0=>g.model_groups.get("mix").unwrap().members.len()==3&&g.model_groups["mix"].label.as_deref()==Some("show"),
 1=>{let m=&g.model_groups["mix"].members;m[0].model.is_none()&&m[1].model.is_none()&&m[2].model.as_deref()==Some("desk")&&m[2].weight==Some(4)},
 2=>{op(&mut g,json!({"op":"set_model_group","name":"mix","group":{}})).unwrap();g.model_groups.len()==1&&g.model_groups["mix"].members.is_empty()},
 3=>{let rem=json!({"op":"remove_model_group","name":"mix "});op(&mut g,rem.clone()).unwrap();g.model_groups.is_empty()&&op(&mut g,rem).is_err_and(|e|format!("{e:?}").starts_with("UnknownModelGroup("))},
 4=>{op(&mut g,json!({"op":"set_route","set":{"listing":"merged","qualified":true}})).unwrap();g.catalog.listing==Some(ModelListing::Merged)&&!g.catalog.qualified},
 _=>{op(&mut g,json!({"op":"set_route","set":{"listing":"all"}})).unwrap();op(&mut g,json!({"op":"set_route","set":{"qualified":true}})).unwrap();let old=g.catalog.listing.is_none()&&g.catalog.qualified;op(&mut g,json!({"op":"set_route","set":{"listing":"merged"},"clear":["listing"]})).unwrap();old&&g.catalog.listing.is_none()&&!g.catalog.qualified}
 }
}

// src/connection/sender/api.rs
// 强类型 NapCat API 方法：只做参数拼装，连接与请求等待逻辑留在 mod.rs。

use super::*;

impl Sender {
    /// `get_status`：返回成功响应的 data。
    pub async fn get_status(&self) -> Result<Value> {
        self.request_data("get_status", serde_json::json!({})).await
    }
    /// `get_version_info`：返回成功响应的 data。
    pub async fn get_version_info(&self) -> Result<Value> {
        self.request_data("get_version_info", serde_json::json!({}))
            .await
    }
    /// `get_friend_list`：返回成功响应的 data。
    pub async fn get_friend_list(&self, no_cache: bool) -> Result<Value> {
        self.request_data("get_friend_list", serde_json::json!({"no_cache": no_cache}))
            .await
    }
    /// `get_stranger_info`：返回成功响应的 data。
    pub async fn get_stranger_info(&self, user_id: u64) -> Result<Value> {
        self.request_data("get_stranger_info", serde_json::json!({"user_id": user_id}))
            .await
    }
    /// `get_group_list`：返回成功响应的 data。
    pub async fn get_group_list(&self) -> Result<Value> {
        self.request_data("get_group_list", serde_json::json!({}))
            .await
    }
    /// `get_group_info`：返回成功响应的 data。
    pub async fn get_group_info(&self, group_id: u64, no_cache: bool) -> Result<Value> {
        self.request_data(
            "get_group_info",
            serde_json::json!({"group_id": group_id, "no_cache": no_cache}),
        )
        .await
    }
    /// `get_group_member_info`：返回成功响应的 data。
    pub async fn get_group_member_info(
        &self,
        group_id: u64,
        user_id: u64,
        no_cache: bool,
    ) -> Result<Value> {
        self.request_data(
            "get_group_member_info",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "no_cache": no_cache}),
        )
        .await
    }
    /// `get_group_member_list`：返回成功响应的 data。
    pub async fn get_group_member_list(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_member_list",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_group_honor_info`：返回成功响应的 data。
    pub async fn get_group_honor_info(&self, group_id: u64, kind: &str) -> Result<Value> {
        self.request_data(
            "get_group_honor_info",
            serde_json::json!({"group_id": group_id, "type": kind}),
        )
        .await
    }
    /// `get_msg`：返回成功响应的 data。
    pub async fn get_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data("get_msg", serde_json::json!({"message_id": message_id}))
            .await
    }
    /// `get_forward_msg`：返回成功响应的 data。
    pub async fn get_forward_msg(&self, message_id: &str) -> Result<Value> {
        self.request_data(
            "get_forward_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `get_group_msg_history`：返回成功响应的 data。
    pub async fn get_group_msg_history(
        &self,
        group_id: u64,
        message_seq: Option<&str>,
        count: u32,
        reverse_order: bool,
    ) -> Result<Value> {
        let mut params = serde_json::json!({"group_id": group_id, "message_seq": message_seq, "count": count, "reverse_order": reverse_order});
        if message_seq.is_none() {
            params.as_object_mut().unwrap().remove("message_seq");
        }
        self.request_data("get_group_msg_history", params).await
    }
    /// `get_friend_msg_history`：返回成功响应的 data。
    pub async fn get_friend_msg_history(
        &self,
        user_id: u64,
        message_seq: Option<&str>,
        count: u32,
        reverse_order: bool,
    ) -> Result<Value> {
        let mut params = serde_json::json!({"user_id": user_id, "message_seq": message_seq, "count": count, "reverse_order": reverse_order});
        if message_seq.is_none() {
            params.as_object_mut().unwrap().remove("message_seq");
        }
        self.request_data("get_friend_msg_history", params).await
    }
    /// `get_image`：返回成功响应的 data。
    pub async fn get_image(&self, file: &str) -> Result<Value> {
        self.request_data("get_image", serde_json::json!({"file": file}))
            .await
    }
    /// `get_file`：返回成功响应的 data。
    pub async fn get_file(&self, file: &str) -> Result<Value> {
        self.request_data("get_file", serde_json::json!({"file": file}))
            .await
    }
    /// `get_record`：返回成功响应的 data。
    pub async fn get_record(&self, file: &str, out_format: &str) -> Result<Value> {
        self.request_data(
            "get_record",
            serde_json::json!({"file": file, "out_format": out_format}),
        )
        .await
    }
    /// `ocr_image`：返回成功响应的 data。
    pub async fn ocr_image(&self, image: &str) -> Result<Value> {
        self.request_data("ocr_image", serde_json::json!({"image": image}))
            .await
    }
    /// `can_send_image`：返回成功响应的 data。
    pub async fn can_send_image(&self) -> Result<Value> {
        self.request_data("can_send_image", serde_json::json!({}))
            .await
    }
    /// `can_send_record`：返回成功响应的 data。
    pub async fn can_send_record(&self) -> Result<Value> {
        self.request_data("can_send_record", serde_json::json!({}))
            .await
    }
    /// `send_like`：返回成功响应的 data。
    pub async fn send_like(&self, user_id: u64, times: u32) -> Result<Value> {
        self.request_data(
            "send_like",
            serde_json::json!({"user_id": user_id, "times": times}),
        )
        .await
    }
    /// `set_friend_add_request`：返回成功响应的 data。
    pub async fn set_friend_add_request(
        &self,
        flag: &str,
        approve: bool,
        remark: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_friend_add_request",
            serde_json::json!({"flag": flag, "approve": approve, "remark": remark}),
        )
        .await
    }
    /// `set_group_add_request`：返回成功响应的 data。
    pub async fn set_group_add_request(
        &self,
        flag: &str,
        approve: bool,
        reason: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_group_add_request",
            serde_json::json!({"flag": flag, "approve": approve, "reason": reason}),
        )
        .await
    }
    /// `set_friend_remark`：返回成功响应的 data。
    pub async fn set_friend_remark(&self, user_id: u64, remark: &str) -> Result<Value> {
        self.request_data(
            "set_friend_remark",
            serde_json::json!({"user_id": user_id, "remark": remark}),
        )
        .await
    }
    /// `set_group_ban`：返回成功响应的 data。
    pub async fn set_group_ban(&self, group_id: u64, user_id: u64, duration: u32) -> Result<Value> {
        self.request_data(
            "set_group_ban",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "duration": duration}),
        )
        .await
    }
    /// `set_group_kick`：返回成功响应的 data。
    pub async fn set_group_kick(
        &self,
        group_id: u64,
        user_id: u64,
        reject_add_request: bool,
    ) -> Result<Value> {
        self.request_data("set_group_kick", serde_json::json!({"group_id": group_id, "user_id": user_id, "reject_add_request": reject_add_request})).await
    }
    /// `set_group_whole_ban`：返回成功响应的 data。
    pub async fn set_group_whole_ban(&self, group_id: u64, enable: bool) -> Result<Value> {
        self.request_data(
            "set_group_whole_ban",
            serde_json::json!({"group_id": group_id, "enable": enable}),
        )
        .await
    }
    /// `set_group_admin`：返回成功响应的 data。
    pub async fn set_group_admin(
        &self,
        group_id: u64,
        user_id: u64,
        enable: bool,
    ) -> Result<Value> {
        self.request_data(
            "set_group_admin",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "enable": enable}),
        )
        .await
    }
    /// `set_group_card`：返回成功响应的 data。
    pub async fn set_group_card(&self, group_id: u64, user_id: u64, card: &str) -> Result<Value> {
        self.request_data(
            "set_group_card",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "card": card}),
        )
        .await
    }
    /// `set_group_name`：返回成功响应的 data。
    pub async fn set_group_name(&self, group_id: u64, group_name: &str) -> Result<Value> {
        self.request_data(
            "set_group_name",
            serde_json::json!({"group_id": group_id, "group_name": group_name}),
        )
        .await
    }
    /// `set_group_leave`：返回成功响应的 data。
    pub async fn set_group_leave(&self, group_id: u64, is_dismiss: bool) -> Result<Value> {
        self.request_data(
            "set_group_leave",
            serde_json::json!({"group_id": group_id, "is_dismiss": is_dismiss}),
        )
        .await
    }
    /// `set_group_special_title`：返回成功响应的 data。
    pub async fn set_group_special_title(
        &self,
        group_id: u64,
        user_id: u64,
        special_title: &str,
    ) -> Result<Value> {
        self.request_data("set_group_special_title", serde_json::json!({"group_id": group_id, "user_id": user_id, "special_title": special_title})).await
    }
    /// `group_poke`：返回成功响应的 data。
    pub async fn group_poke(&self, group_id: u64, user_id: u64) -> Result<Value> {
        self.request_data(
            "group_poke",
            serde_json::json!({"group_id": group_id, "user_id": user_id}),
        )
        .await
    }
    /// `friend_poke`：返回成功响应的 data。
    pub async fn friend_poke(&self, user_id: u64) -> Result<Value> {
        self.request_data("friend_poke", serde_json::json!({"user_id": user_id}))
            .await
    }
    /// `set_self_longnick`：返回成功响应的 data。
    pub async fn set_self_longnick(&self, long_nick: &str) -> Result<Value> {
        self.request_data(
            "set_self_longnick",
            serde_json::json!({"longNick": long_nick}),
        )
        .await
    }
    /// `set_input_status`：返回成功响应的 data。
    pub async fn set_input_status(&self, user_id: u64, event_type: u32) -> Result<Value> {
        self.request_data(
            "set_input_status",
            serde_json::json!({"user_id": user_id, "event_type": event_type}),
        )
        .await
    }
    /// `get_essence_msg_list`：返回成功响应的 data。
    pub async fn get_essence_msg_list(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_essence_msg_list",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `set_essence_msg`：返回成功响应的 data。
    pub async fn set_essence_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data(
            "set_essence_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `delete_essence_msg`：返回成功响应的 data。
    pub async fn delete_essence_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data(
            "delete_essence_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `upload_group_file`：返回成功响应的 data。
    pub async fn upload_group_file(
        &self,
        group_id: u64,
        file: &str,
        name: &str,
        folder: Option<&str>,
    ) -> Result<Value> {
        let mut params =
            serde_json::json!({"group_id": group_id, "file": file, "name": name, "folder": folder});
        if folder.is_none() {
            params.as_object_mut().unwrap().remove("folder");
        }
        self.request_data("upload_group_file", params).await
    }
    /// `upload_private_file`：返回成功响应的 data。
    pub async fn upload_private_file(&self, user_id: u64, file: &str, name: &str) -> Result<Value> {
        self.request_data(
            "upload_private_file",
            serde_json::json!({"user_id": user_id, "file": file, "name": name}),
        )
        .await
    }
    /// `get_group_root_files`：返回成功响应的 data。
    pub async fn get_group_root_files(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_root_files",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_group_files_by_folder`：返回成功响应的 data。
    pub async fn get_group_files_by_folder(&self, group_id: u64, folder_id: &str) -> Result<Value> {
        self.request_data(
            "get_group_files_by_folder",
            serde_json::json!({"group_id": group_id, "folder_id": folder_id}),
        )
        .await
    }
    /// `get_group_file_url`：返回成功响应的 data。
    pub async fn get_group_file_url(&self, group_id: u64, file_id: &str) -> Result<Value> {
        self.request_data(
            "get_group_file_url",
            serde_json::json!({"group_id": group_id, "file_id": file_id}),
        )
        .await
    }
    /// `get_group_file_system_info`：返回成功响应的 data。
    pub async fn get_group_file_system_info(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_file_system_info",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `create_group_file_folder`：返回成功响应的 data。
    pub async fn create_group_file_folder(&self, group_id: u64, name: &str) -> Result<Value> {
        self.request_data(
            "create_group_file_folder",
            serde_json::json!({"group_id": group_id, "name": name}),
        )
        .await
    }
    /// `delete_group_folder`：返回成功响应的 data。
    pub async fn delete_group_folder(&self, group_id: u64, folder_id: &str) -> Result<Value> {
        self.request_data(
            "delete_group_folder",
            serde_json::json!({"group_id": group_id, "folder_id": folder_id}),
        )
        .await
    }
    /// `delete_group_file`：返回成功响应的 data。
    pub async fn delete_group_file(&self, group_id: u64, file_id: &str) -> Result<Value> {
        self.request_data(
            "delete_group_file",
            serde_json::json!({"group_id": group_id, "file_id": file_id}),
        )
        .await
    }
    /// `_send_group_notice`：返回成功响应的 data。
    pub async fn send_group_notice(&self, group_id: u64, content: &str) -> Result<Value> {
        self.request_data(
            "_send_group_notice",
            serde_json::json!({"group_id": group_id, "content": content}),
        )
        .await
    }
    /// `_get_group_notice`：返回成功响应的 data。
    pub async fn get_group_notice(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "_get_group_notice",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `_del_group_notice`：返回成功响应的 data。
    pub async fn delete_group_notice(&self, group_id: u64, notice_id: &str) -> Result<Value> {
        self.request_data(
            "_del_group_notice",
            serde_json::json!({"group_id": group_id, "notice_id": notice_id}),
        )
        .await
    }
    /// `get_group_at_all_remain`：返回成功响应的 data。
    pub async fn get_group_at_all_remain(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_at_all_remain",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_credentials`：返回成功响应的 data。
    pub async fn get_credentials(&self, domain: &str) -> Result<Value> {
        self.request_data("get_credentials", serde_json::json!({"domain": domain}))
            .await
    }
    /// `send_group_msg`：返回成功响应的 data。
    pub async fn send_group_segments(
        &self,
        group_id: u64,
        message: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_group_msg",
            serde_json::json!({"group_id": group_id, "message": message}),
        )
        .await
    }
    /// `send_private_msg`：返回成功响应的 data。
    pub async fn send_private_segments(
        &self,
        user_id: u64,
        message: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_private_msg",
            serde_json::json!({"user_id": user_id, "message": message}),
        )
        .await
    }
    /// `send_group_forward_msg`：返回成功响应的 data。
    pub async fn send_group_forward_msg(
        &self,
        group_id: u64,
        messages: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_group_forward_msg",
            serde_json::json!({"group_id": group_id, "messages": messages}),
        )
        .await
    }
    /// `send_private_forward_msg`：返回成功响应的 data。
    pub async fn send_private_forward_msg(
        &self,
        user_id: u64,
        messages: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_private_forward_msg",
            serde_json::json!({"user_id": user_id, "messages": messages}),
        )
        .await
    }
    /// `delete_msg`：返回成功响应的 data。
    pub async fn delete_msg_signed(&self, message_id: i64) -> Result<Value> {
        self.request_data("delete_msg", serde_json::json!({"message_id": message_id}))
            .await
    }
    /// `set_msg_emoji_like`：返回成功响应的 data。
    pub async fn set_msg_emoji_like_signed(
        &self,
        message_id: i64,
        emoji_id: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_msg_emoji_like",
            serde_json::json!({"message_id": message_id, "emoji_id": emoji_id}),
        )
        .await
    }
}

impl Sender {
    /// 执行 SDK 发送协议中的强类型动作；这是核心插件桥接的唯一入口。
    pub(crate) async fn execute_action(
        &self,
        action: &luo9_sdk::send::SendAction,
    ) -> Result<Value> {
        use luo9_sdk::send::SendAction;
        match action {
            SendAction::SendGroupMsg { group_id, message } => {
                self.send_group_message(*group_id, message).await
            }
            SendAction::SendPrivateMsg { user_id, message } => {
                self.send_private_message(*user_id, message).await
            }
            SendAction::DeleteMsg { message_id } => self.delete_msg(*message_id).await,
            SendAction::SetMsgEmojiLike {
                message_id,
                emoji_id,
            } => self.set_msg_emoji_like(*message_id, *emoji_id).await,
            SendAction::SendGroupSegments { group_id, message } => {
                self.send_group_segments(*group_id, message.clone()).await
            }
            SendAction::SendPrivateSegments { user_id, message } => {
                self.send_private_segments(*user_id, message.clone()).await
            }
            SendAction::Query { api, params, .. } => self.request_data(api, params.clone()).await,
        }
    }

    pub(crate) async fn execute_query(&self, api: &str, params: Value) -> Result<Value> {
        self.send_api(api, params).await
    }
}

